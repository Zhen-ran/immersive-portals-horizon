//! Immersive Portals for Horizon: see-through nether and end portals with
//! seamless travel, written fresh in Rust against the pinned Horizon SDK.
//! The behaviour list and the plan live in PORT.md; portal maths in `rules`,
//! discovery and pairing in `registry`, hooks here only translate.

pub mod registry;
pub mod rules;

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

use mod_api::{
    BlockKey, ChunkRef, ClientHost, ClientTickPostEvent, EnderPearlTeleportEvent, EntityPortalEvent,
    EntityTickPostEvent, Flow, Hooks, LevelLoadEvent, LevelRef, LevelUnloadEvent, Passage, PassageId,
    PassageTurn, Players, PortalAngle, Registrar, RegistrationContext, ServerHost, ServerTickEvent,
    ServerTickPhase, SettingSpec, TicketController, TicketsRegistrar,
};
use mod_api::Vec3 as ApiVec3;

use registry::{BPos, PortalKind};
use rules::{PortalLink, Turn, V3};

/// (key, label, default). Labels also ship in assets/immersive_portals/lang/en_us.json.
const SETTINGS: [(&str, &str, bool); 3] = [
    (
        "immersive_portals.immersive_end_portals",
        "immersive_portals.setting.immersive_end_portals",
        true,
    ),
    (
        "immersive_portals.slow_fall_after_end_portal",
        "immersive_portals.setting.slow_fall_after_end_portal",
        true,
    ),
    (
        "immersive_portals.seamless_travel",
        "immersive_portals.setting.seamless_travel",
        true,
    ),
];

#[derive(Clone, Copy)]
struct PortalKeys {
    nether: BlockKey,
    end_portal: BlockKey,
    end_gateway: BlockKey,
}

/// A same-level link the client may cross today: registered by the server and
/// kept here so the client half (same process in singleplayer) can name it.
#[derive(Clone, Copy)]
struct SameLevelLink {
    level: LevelRef,
    link: PortalLink,
    id: PassageId,
    width: f64,
    height: f64,
}

/// Chunks held loaded around a pearl landing until `expiry` (server ticks).
#[derive(Clone, Copy)]
struct Preload {
    chunk: ChunkRef,
    op: u128,
    expiry: u64,
}

#[derive(Default)]
struct Shared {
    keys: Option<PortalKeys>,
    controller: Option<TicketController>,
    registered: HashSet<String>,
    same_level: Vec<SameLevelLink>,
    last_feet: Option<V3>,
    slow_fall: HashSet<u32>,
    preloads: Vec<Preload>,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(|| Mutex::new(Shared::default()));

fn to_api(v: V3) -> ApiVec3 {
    ApiVec3::new(v.x, v.y, v.z)
}

fn to_api_turn(t: Turn) -> PassageTurn {
    match t {
        Turn::None => PassageTurn::None,
        Turn::Clockwise90 => PassageTurn::Clockwise90,
        Turn::Clockwise180 => PassageTurn::Clockwise180,
        Turn::Counterclockwise90 => PassageTurn::Counterclockwise90,
    }
}

#[derive(Default)]
struct Mod {
    scan_tick: AtomicU64,
    next_op: AtomicU64,
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, registrar: &mut dyn Registrar, _cx: &RegistrationContext) {
        for (key, label, default) in SETTINGS {
            let _ = registrar.register_setting(SettingSpec::toggle(key, label, default));
        }
        if let Ok(mut sh) = SHARED.lock() {
            sh.keys = Some(PortalKeys {
                nether: registrar.block_key("minecraft:nether_portal"),
                end_portal: registrar.block_key("minecraft:end_portal"),
                end_gateway: registrar.block_key("minecraft:end_gateway"),
            });
            sh.controller = Some(registrar.register_ticket_controller("preload", false));
        }
    }

    fn level_load(&self, _host: &mut dyn ServerHost, event: &mut LevelLoadEvent<'_>) {
        eprintln!("immersive_portals: level loaded: {}", event.dimension);
    }

    fn level_unload(&self, host: &mut dyn ServerHost, event: &mut LevelUnloadEvent<'_>) {
        // The engine drops a closing level's passages; forget ours with it.
        if let Some(level) = host.level(event.dimension) {
            if let Ok(mut sh) = SHARED.lock() {
                let before = sh.same_level.len();
                sh.same_level.retain(|l| l.level != level);
                sh.registered.retain(|k| !k.contains(&format!("{level:?}")));
                eprintln!(
                    "immersive_portals: level {} unloaded, dropped {} same-level links",
                    event.dimension,
                    before - sh.same_level.len()
                );
            }
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        let tick = self.scan_tick.fetch_add(1, Ordering::Relaxed);
        release_expired_preloads(host, tick);
        // Discovery is a scan, so it runs every 20 ticks, not every tick.
        if tick % 20 != 0 {
            return;
        }
        scan_around_players(host);
    }

    fn entity_portal(&self, host: &mut dyn ServerHost, event: &mut EntityPortalEvent<'_>) {
        // Someone is leaving through the block at `pos`. If it is an end
        // portal, they arrive in the End falling: start their drift-down.
        let Some(keys) = SHARED.lock().ok().and_then(|sh| sh.keys) else {
            return;
        };
        let Some(level) = host.level(event.dimension) else {
            return;
        };
        let Some(state) = level.block_state(&*host, event.pos) else {
            return;
        };
        if state.block() == keys.end_portal {
            if let Ok(mut sh) = SHARED.lock() {
                sh.slow_fall.insert(event.entity);
            }
            eprintln!(
                "immersive_portals: entity {} entered an end portal at {:?}, drift-down on",
                event.entity, event.pos
            );
        }
    }

    fn entity_tick_post(&self, host: &mut dyn ServerHost, event: &mut EntityTickPostEvent<'_>) {
        let granted = SHARED
            .lock()
            .map(|sh| sh.slow_fall.contains(&event.entity))
            .unwrap_or(false);
        if !granted {
            return;
        }
        // The drift only applies in the End, and only until landing.
        let mut forget = event.dimension != "minecraft:the_end";
        if let Some(entity) = host.entity(event.entity) {
            if entity.on_ground(&*host) == Some(true) {
                forget = true;
            } else {
                if let Some(v) = entity.velocity(&*host) {
                    let capped = rules::capped_fall_velocity(V3::new(v[0], v[1], v[2]));
                    if capped.y != v[1] {
                        entity.set_velocity(&mut *host, [capped.x, capped.y, capped.z]);
                    }
                }
                entity.reset_fall_distance(&mut *host);
            }
        } else {
            forget = true;
        }
        if forget {
            if let Ok(mut sh) = SHARED.lock() {
                sh.slow_fall.remove(&event.entity);
            }
        }
    }

    fn ender_pearl_teleport(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EnderPearlTeleportEvent<'_>,
    ) -> Flow {
        if event.cancelled {
            return Flow::Continue;
        }
        let Some(controller) = SHARED.lock().ok().and_then(|sh| sh.controller) else {
            return Flow::Continue;
        };
        // The pearl may have crossed a portal: its level is where the target
        // counts. Fall back to the owner's level for an ordinary throw.
        let level = host
            .entity(event.pearl)
            .and_then(|pearl| pearl.level(&*host))
            .or_else(|| event.owner.level(&*host));
        let Some(level) = level else {
            return Flow::Continue;
        };
        let op = (self.next_op.fetch_add(1, Ordering::Relaxed) + 1) as u128;
        let expiry = self.scan_tick.load(Ordering::Relaxed) + 600;
        let (cx, cz) = (
            event.target[0].floor() as i32 >> 4,
            event.target[2].floor() as i32 >> 4,
        );
        let mut held = 0;
        for dx in -1..=1 {
            for dz in -1..=1 {
                let at = [cx + dx, cz + dz];
                let Some(chunk) = host.chunk(level, at) else {
                    continue;
                };
                if chunk.set_transient_forced(&mut *host, controller, op, true, false) {
                    held += 1;
                    if let Ok(mut sh) = SHARED.lock() {
                        sh.preloads.push(Preload { chunk, op, expiry });
                    }
                }
            }
        }
        eprintln!(
            "immersive_portals: pearl landing {:?} preloaded {held} chunks around [{cx}, {cz}]",
            event.target
        );
        Flow::Continue
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        let Some(player) = host.local_player() else {
            if let Ok(mut sh) = SHARED.lock() {
                sh.last_feet = None;
            }
            return;
        };
        let Some(feet) = player.entity().position(&*host) else {
            return;
        };
        let cur = V3::new(feet[0], feet[1], feet[2]);
        let mut to_cross: Option<PassageId> = None;
        if let Ok(mut sh) = SHARED.lock() {
            if let Some(prev) = sh.last_feet {
                for l in &sh.same_level {
                    if l.link.crossed(prev, cur, l.width, l.height) {
                        to_cross = Some(l.id);
                        break;
                    }
                }
            }
            sh.last_feet = Some(cur);
        }
        if let Some(id) = to_cross {
            match host.cross_passage(id) {
                Ok(()) => eprintln!("immersive_portals: crossed same-level passage {id:?}"),
                Err(e) => eprintln!("immersive_portals: passage cross refused: {e:?}"),
            }
        }
    }
}

fn release_expired_preloads(host: &mut dyn ServerHost, tick: u64) {
    let Some(controller) = SHARED.lock().ok().and_then(|sh| sh.controller) else {
        return;
    };
    let expired: Vec<Preload> = {
        let Ok(mut sh) = SHARED.lock() else { return };
        let (gone, kept): (Vec<Preload>, Vec<Preload>) = sh
            .preloads
            .drain(..)
            .partition(|p| tick >= p.expiry);
        sh.preloads = kept;
        gone
    };
    for p in expired {
        p.chunk.set_transient_forced(&mut *host, controller, p.op, false, false);
    }
}

fn scan_around_players(host: &mut dyn ServerHost) {
    let Some(keys) = SHARED.lock().ok().and_then(|sh| sh.keys) else {
        return;
    };
    const RADIUS: i32 = 16;
    for player in host.players().server_players() {
        let Some(level) = player.level(&*host) else {
            continue;
        };
        let Some(pos) = player.entity().position(&*host) else {
            continue;
        };
        let c = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
        let (mut nether, mut end_portal, mut end_gateway) = (
            Vec::<BPos>::new(),
            Vec::<BPos>::new(),
            Vec::<BPos>::new(),
        );
        for x in (c[0] - RADIUS)..=(c[0] + RADIUS) {
            for y in (c[1] - RADIUS)..=(c[1] + RADIUS) {
                for z in (c[2] - RADIUS)..=(c[2] + RADIUS) {
                    let Some(state) = level.block_state(&*host, [x, y, z]) else {
                        continue;
                    };
                    let k = state.block();
                    if k == keys.nether {
                        nether.push([x, y, z]);
                    } else if k == keys.end_portal {
                        end_portal.push([x, y, z]);
                    } else if k == keys.end_gateway {
                        end_gateway.push([x, y, z]);
                    }
                }
            }
        }
        register_cross_level(host, level, PortalKind::Nether, &nether);
        register_cross_level(host, level, PortalKind::EndReturn, &end_portal);
        register_gateway_pairs(host, level, &end_gateway);
    }
}

/// Vanilla portal frames: register a passage to the exit the game itself
/// computes. Cross-level passages register fine but are not sent to clients
/// and cannot be crossed yet (engine `FarLevel` refusal) — the registry keeps
/// them ready for the native crossing slice.
fn register_cross_level(host: &mut dyn ServerHost, level: LevelRef, kind: PortalKind, blocks: &[BPos]) {
    for frame in registry::discover(kind, blocks) {
        let dedupe = format!("{level:?}|{kind:?}|{:?}|{:?}", frame.min, frame.max);
        {
            let Ok(mut sh) = SHARED.lock() else { continue };
            if !sh.registered.insert(dedupe) {
                continue;
            }
        }
        let exit = match level.portal_destination(&*host, frame.min, [0.6, 1.8]) {
            Ok(exit) => exit,
            Err(e) => {
                eprintln!("immersive_portals: {kind:?} at {:?}: no exit ({e:?})", frame.min);
                continue;
            }
        };
        let turn = match exit.rotation.yaw {
            PortalAngle::Turn(d) | PortalAngle::Set(d) => registry::turn_from_yaw_delta(d as f64),
            _ => Turn::None,
        };
        let dest = V3::new(exit.pos[0], exit.pos[1], exit.pos[2]);
        let passage = Passage {
            origin: to_api(frame.frame.origin),
            axis_w: to_api(frame.frame.axis_w),
            axis_h: to_api(frame.frame.axis_h),
            width: frame.width,
            height: frame.height,
            destination: to_api(dest),
            turn: to_api_turn(turn),
            destination_level: Some(exit.level.dimension()),
            ..Passage::default()
        };
        match level.register_passage(&mut *host, passage) {
            Ok(id) => eprintln!(
                "immersive_portals: registered {kind:?} passage {id:?} {:?} -> {dest:?} in {:?}",
                frame.frame.origin,
                exit.level.dimension()
            ),
            Err(e) => eprintln!("immersive_portals: passage refused for {kind:?} at {:?}: {e:?}", frame.min),
        }
    }
}

/// End gateways in one level link to each other. Same-level passages are sent
/// to clients today, so these are crossable now (singleplayer client keeps
/// the ids in `SHARED`). The rectangle is the block's south face.
fn register_gateway_pairs(host: &mut dyn ServerHost, level: LevelRef, blocks: &[BPos]) {
    let frames: Vec<registry::DiscoveredFrame> = blocks
        .iter()
        .filter_map(|&p| {
            let origin = V3::new(p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 1.0);
            let frame = rules::Frame::new(origin, V3::new(1.0, 0.0, 0.0), V3::new(0.0, 1.0, 0.0))?;
            Some(registry::DiscoveredFrame {
                kind: PortalKind::EndGateway,
                frame,
                width: 1.0,
                height: 1.0,
                min: p,
                max: p,
            })
        })
        .collect();
    for (a, b) in registry::pair_up(&frames) {
        for (from_i, to_i) in [(a, b), (b, a)] {
            let from = &frames[from_i];
            let to = &frames[to_i];
            let dedupe = format!("gw|{level:?}|{:?}|{:?}", from.min, to.min);
            {
                let Ok(mut sh) = SHARED.lock() else { continue };
                if !sh.registered.insert(dedupe) {
                    continue;
                }
            }
            let passage = Passage {
                origin: to_api(from.frame.origin),
                axis_w: to_api(from.frame.axis_w),
                axis_h: to_api(from.frame.axis_h),
                width: 1.0,
                height: 1.0,
                destination: to_api(to.frame.origin),
                turn: to_api_turn(Turn::None),
                destination_level: None,
                ..Passage::default()
            };
            match level.register_passage(&mut *host, passage) {
                Ok(id) => {
                    eprintln!("immersive_portals: gateway passage {id:?} {:?} -> {:?}", from.min, to.min);
                    if let Ok(mut sh) = SHARED.lock() {
                        sh.same_level.push(SameLevelLink {
                            level,
                            link: registry::link_for(from, to.frame.origin, Turn::None),
                            id,
                            width: 1.0,
                            height: 1.0,
                        });
                    }
                }
                Err(e) => eprintln!("immersive_portals: gateway passage refused {:?}: {e:?}", from.min),
            }
        }
    }
}
