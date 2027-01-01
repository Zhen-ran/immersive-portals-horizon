//! Immersive Portals for Horizon: see-through nether and end portals with
//! seamless travel, written fresh in Rust against the pinned Horizon SDK.
//! The behaviour list and the plan live in PORT.md; portal maths in `rules`,
//! discovery and pairing in `registry`, hooks here only translate.

pub mod registry;
pub mod rules;

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

use mod_api::{
    AttackEntityEvent, BlockKey, ChunkArea, ChunkAreaMode, ChunkPos, ChunkRef, ClientHost,
    ClientTickPostEvent, EnderPearlTeleportEvent, EntityPortalEvent, EntityTickPostEvent, Flow, Hooks,
    LevelLoadEvent, LevelRef, LevelUnloadEvent, LivingRef, LoopContext, Passage, PassageId,
    PassageTurn, PlayerRef, PlayerTeleportEndGatewayEvent, Players, PlaySoundEvent, PortalAngle,
    Registrar, RegistrationContext, ServerHost, ServerTickEvent, ServerTickPhase, SettingSpec,
    TeleportCommandEvent, TicketController, TicketsRegistrar, ViewedLevelSoundEvent,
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

/// A frame the scan found, kept for cross-portal mob chases and for asking
/// the engine to stream the destination level to this player.
#[derive(Clone, Copy)]
struct StoredFrame {
    level: LevelRef,
    kind: PortalKind,
    frame: rules::Frame,
    centre: V3,
    min: BPos,
    dest_centre: V3,
    dest_level: Option<LevelRef>,
    turn: Turn,
    scale: f64,
}

/// A mob that was hit through (or beside) a portal and should come after you.
#[derive(Clone, Copy)]
struct AggroRecord {
    mob_id: u32,
    player: PlayerRef,
    expiry: u64,
}

#[derive(Default)]
struct Shared {
    keys: Option<PortalKeys>,
    controller: Option<TicketController>,
    registered: HashSet<String>,
    same_level: Vec<SameLevelLink>,
    frames: Vec<StoredFrame>,
    last_feet: Option<V3>,
    slow_fall: HashSet<u32>,
    preloads: Vec<Preload>,
    gateway_trips: HashMap<u128, (u64, BPos, PlayerRef)>,
    aggro: Vec<AggroRecord>,
    player_areas: Vec<(PlayerRef, Vec<ChunkArea>)>,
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
        process_records(host, tick);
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
        let held = preload_around(host, level, controller, *event.target, op, expiry);
        eprintln!(
            "immersive_portals: pearl landing {:?} preloaded {held} chunks",
            event.target
        );
        Flow::Continue
    }

    fn play_sound(&self, _context: &dyn LoopContext, event: &mut PlaySoundEvent<'_>) {
        // Quiet nether portals: the ambient hiss never starts.
        if event.starting && event.original.identifier == "minecraft:block.nether_portal.ambient" {
            *event.sound = None;
        }
    }

    fn player_teleport_end_gateway(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerTeleportEndGatewayEvent<'_>,
    ) -> Flow {
        if event.cancelled {
            return Flow::Continue;
        }
        let now = self.scan_tick.load(Ordering::Relaxed);
        // Bounce-back guard: you just came through a gateway and are still
        // standing in the one you arrived at — going straight back is the
        // vanilla arrival retrigger, not a choice. Step out first.
        let recent = SHARED
            .lock()
            .ok()
            .and_then(|sh| sh.gateway_trips.get(&event.player).copied());
        if let Some((tick, gateway, player)) = recent {
            if now.saturating_sub(tick) < 600 {
                if let Some(pos) = player.entity().position(&*host) {
                    let feet = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
                    if feet == gateway || feet == event.gateway {
                        eprintln!(
                            "immersive_portals: gateway bounce blocked for {} at {:?}",
                            event.name, event.gateway
                        );
                        return Flow::Cancel;
                    }
                }
            }
        }
        if let Some(player) = host.players().player_by_name(event.name) {
            if let Ok(mut sh) = SHARED.lock() {
                sh.gateway_trips.insert(event.player, (now, event.gateway, player));
            }
        }
        Flow::Continue
    }

    fn teleport_command(&self, host: &mut dyn ServerHost, event: &mut TeleportCommandEvent<'_>) -> Flow {
        if event.cancelled {
            return Flow::Continue;
        }
        if let Some(controller) = SHARED.lock().ok().and_then(|sh| sh.controller) {
            if let Some(level) = host.level(event.dimension) {
                let op = (self.next_op.fetch_add(1, Ordering::Relaxed) + 1) as u128;
                let expiry = self.scan_tick.load(Ordering::Relaxed) + 600;
                let held = preload_around(host, level, controller, *event.to, op, expiry);
                eprintln!(
                    "immersive_portals: /tp landing {:?} in {} preloaded {held} chunks",
                    event.to, event.dimension
                );
            }
        }
        Flow::Continue
    }

    fn attack_entity(&self, host: &mut dyn ServerHost, event: &mut AttackEntityEvent<'_>) -> Flow {
        if event.cancelled {
            return Flow::Continue;
        }
        let Ok(mob_id) = u32::try_from(event.entity) else {
            return Flow::Continue;
        };
        let Some(entity) = host.entity(mob_id) else {
            return Flow::Continue;
        };
        // This event does not name the attacker; the nearest player to the
        // mob is the one who just hit it (in singleplayer, the only player).
        let Some(pos) = entity.position(&*host) else {
            return Flow::Continue;
        };
        let attacker = host
            .players()
            .server_players()
            .into_iter()
            .filter_map(|p| {
                let pp = p.entity().position(&*host)?;
                let d = (pp[0] - pos[0]).powi(2) + (pp[1] - pos[1]).powi(2) + (pp[2] - pos[2]).powi(2);
                Some((p, d))
            })
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(p, _)| p);
        if let Some(player) = attacker {
            let expiry = self.scan_tick.load(Ordering::Relaxed) + 200;
            if let Ok(mut sh) = SHARED.lock() {
                sh.aggro.retain(|r| r.mob_id != mob_id);
                sh.aggro.push(AggroRecord { mob_id, player, expiry });
            }
        }
        Flow::Continue
    }

    fn viewed_level_sound(&self, host: &mut dyn ClientHost, event: &mut ViewedLevelSoundEvent<'_>) {
        // A sound from a level this client views (a portal's far side):
        // replay it through the nearest portal into our own level.
        let Some(player) = host.local_player() else {
            return;
        };
        let Some(ppos) = player.entity().position(&*host) else {
            return;
        };
        let link = SHARED.lock().ok().and_then(|sh| {
            sh.frames
                .iter()
                .filter(|f| f.dest_level == Some(event.level))
                .min_by(|a, b| {
                    let da = dist2(event.position, a.dest_centre);
                    let db = dist2(event.position, b.dest_centre);
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|f| PortalLink {
                    near: f.frame,
                    far_origin: f.dest_centre,
                    turn: f.turn,
                    scale: f.scale,
                })
        });
        let Some(link) = link else {
            return;
        };
        let at = link.transform_point_inverse(V3::new(event.position[0], event.position[1], event.position[2]));
        let distance = dist2(ppos, at).sqrt();
        *event.play_at = Some([at.x, at.y, at.z]);
        event.volume = (event.volume - (distance / 16.0) as f32).max(0.0);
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
        refresh_view_areas(host, player, level, pos);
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
        if let Ok(mut sh) = SHARED.lock() {
            sh.frames.push(StoredFrame {
                level,
                kind,
                frame: frame.frame,
                centre: frame.frame.origin,
                min: frame.min,
                dest_centre: dest,
                dest_level: Some(exit.level),
                turn,
                scale: 1.0,
            });
        }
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
    if let Ok(mut sh) = SHARED.lock() {
        for f in &frames {
            if !sh.frames.iter().any(|s| s.level == level && s.min == f.min) {
                sh.frames.push(StoredFrame {
                    level,
                    kind: PortalKind::EndGateway,
                    frame: f.frame,
                    centre: f.frame.origin,
                    min: f.min,
                    dest_centre: f.frame.origin,
                    dest_level: None,
                    turn: Turn::None,
                    scale: 1.0,
                });
            }
        }
    }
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

/// Hold the 3x3 chunks around `target` in `level` for a while. Returns how
/// many chunks the ticket took.
fn preload_around(
    host: &mut dyn ServerHost,
    level: LevelRef,
    controller: TicketController,
    target: [f64; 3],
    op: u128,
    expiry: u64,
) -> usize {
    let (cx, cz) = (target[0].floor() as i32 >> 4, target[2].floor() as i32 >> 4);
    let mut held = 0;
    for dx in -1..=1 {
        for dz in -1..=1 {
            let Some(chunk) = host.chunk(level, [cx + dx, cz + dz]) else {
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
    held
}

/// Per-scan bookkeeping: forget gateway trips once the player has stepped
/// out and the grace passed, and keep hit mobs coming after their attacker.
fn process_records(host: &mut dyn ServerHost, tick: u64) {
    let trips: Vec<(u128, u64, BPos, PlayerRef)> = SHARED
        .lock()
        .map(|sh| {
            sh.gateway_trips
                .iter()
                .map(|(uuid, (t, gw, p))| (*uuid, *t, *gw, *p))
                .collect()
        })
        .unwrap_or_default();
    for (uuid, t0, gw, player) in trips {
        let done = tick.saturating_sub(t0) >= 600
            || (tick.saturating_sub(t0) >= 30
                && match player.entity().position(&*host) {
                    Some(pos) => {
                        [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32] != gw
                    }
                    None => true,
                });
        if done {
            if let Ok(mut sh) = SHARED.lock() {
                sh.gateway_trips.remove(&uuid);
            }
        }
    }

    let records: Vec<AggroRecord> = SHARED
        .lock()
        .map(|sh| sh.aggro.iter().copied().filter(|r| tick < r.expiry).collect())
        .unwrap_or_default();
    if let Ok(mut sh) = SHARED.lock() {
        sh.aggro.retain(|r| tick < r.expiry);
    }
    for record in &records {
        chase_or_target(host, record);
    }
}

/// Same level: aim the mob at its attacker. Other level: walk it into the
/// nearest portal frame here — vanilla travel carries it over, and the next
/// record pass picks the chase up on the far side.
fn chase_or_target(host: &mut dyn ServerHost, record: &AggroRecord) {
    let Some(entity) = host.entity(record.mob_id) else {
        return;
    };
    let Some(mob) = host.mob(entity) else {
        return;
    };
    let (Some(player_level), Some(mob_level)) =
        (record.player.level(&*host), entity.level(&*host))
    else {
        return;
    };
    if player_level == mob_level {
        mob.set_target(&mut *host, Some(LivingRef::new(record.player.entity())));
        return;
    }
    let Some(pos) = entity.position(&*host) else {
        return;
    };
    let nearest = SHARED.lock().ok().and_then(|sh| {
        sh.frames
            .iter()
            .filter(|f| f.level == mob_level)
            .min_by(|a, b| {
                let da = dist2(pos, a.centre);
                let db = dist2(pos, b.centre);
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|f| f.centre)
    });
    if let Some(c) = nearest {
        mob.move_to(&mut *host, [c.x, c.y, c.z], 1.0);
    }
}

fn dist2(pos: [f64; 3], c: V3) -> f64 {
    (pos[0] - c.x).powi(2) + (pos[1] - c.y).powi(2) + (pos[2] - c.z).powi(2)
}

/// Ask the engine to keep the destination chunks of nearby portals loaded,
/// ticking and sent to this player's client (viewed levels). Only called
/// when the set actually changes.
fn refresh_view_areas(host: &mut dyn ServerHost, player: PlayerRef, level: LevelRef, pos: [f64; 3]) {
    let mut dests: Vec<(f64, LevelRef, V3)> = SHARED
        .lock()
        .map(|sh| {
            sh.frames
                .iter()
                .filter(|f| f.level == level && f.dest_level.is_some())
                .filter_map(|f| {
                    let d = dist2(pos, f.centre);
                    (d <= 48.0 * 48.0).then_some((d, f.dest_level.unwrap(), f.dest_centre))
                })
                .collect()
        })
        .unwrap_or_default();
    dests.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut areas: Vec<ChunkArea> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (_, dest_level, dc) in dests.into_iter().take(6) {
        let c = ChunkPos::new(dc.x.floor() as i32 >> 4, dc.z.floor() as i32 >> 4);
        if !seen.insert(format!("{dest_level:?}|{}|{}", c.x, c.z)) {
            continue;
        }
        areas.push(ChunkArea::new(dest_level, c, 1, ChunkAreaMode::Ticking));
        areas.push(ChunkArea::new(dest_level, c, 3, ChunkAreaMode::Loaded));
    }
    let changed = {
        let Ok(mut sh) = SHARED.lock() else { return };
        match sh.player_areas.iter_mut().find(|(p, _)| *p == player) {
            Some((_, current)) if *current == areas => false,
            Some((_, current)) => {
                *current = areas.clone();
                true
            }
            None => {
                sh.player_areas.push((player, areas.clone()));
                true
            }
        }
    };
    if changed {
        match player.set_chunk_areas(&mut *host, &areas) {
            Ok(()) => eprintln!(
                "immersive_portals: viewing {} destination areas for player",
                areas.len()
            ),
            Err(e) => eprintln!("immersive_portals: view areas refused: {e:?}"),
        }
    }
}
