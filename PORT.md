# Port: Immersive Portals (Horizon)

- Original: Immersive Portals, Zhen-ran's fork of Immersive Portals: Updated 6.4.2 (Fabric, Minecraft 26.4.1) — https://github.com/Zhen-ran/immersive-portals , upstream https://github.com/DigitalWolf1313/ImmersivePortalsMod-Updated
- Licence: Apache-2.0 (code and assets) -> publishable, keeping its notices
- Horizon pin: 0632bb989214233e82dcd837950a521c15d97d02
- Shape: native
- Scope of this version: same-level passages plus the travel behaviours that need no second view (seamless pearl/`/tp`, destination preload, end slow-fall, settings); see-through cross-dimension rendering follows once it has a home.

Written from the mod's docs and from gameplay observed in the Java fork. No code or assets were taken from the original.

## Behaviour

Evidence: `observed:` `data:` `docs:` `author:` `vanilla:` `assumed:`.
Status: `todo`, `coded`, `done`, `adapted`, `blocked`, `dropped`.

| ID | Behaviour | Evidence | Horizon home | Proof | Status |
|---|---|---|---|---|---|
| B1 | Looking at a lit nether portal shows the destination side live | docs: fork README; observed: Java fork playtest 2027-01-01 | destination level is streamed to the client as a viewed level (`player.set_chunk_areas`, engine horizon#3716); drawing the viewed world through the opening is the remaining native render slice | | blocked |
| B2 | Walking through a nether portal crosses seamlessly, no loading screen | observed: Java fork playtest | `entity_portal` hook; cross-level `Passage` crossing is refused `FarLevel` by the engine (`world/passage.rs`) | | blocked |
| B3 | Nether portals make no ambient hiss | observed: Java fork (sound removed there) | `play_sound` hook cancels `minecraft:block.nether_portal.ambient` at start | | coded |
| B4 | The end return portal is see-through | observed: Java fork playtest | as B1 | | blocked |
| B5 | Return portal sends a player to their own respawn (bed, else world spawn); non-players go to world spawn | observed: Java fork (enderman at the bed fixed per-player) | `entity_portal` + `LevelRef::portal_destination` (SDK `world/portal_destination.rs`) | | todo |
| B6 | Entering an end portal drifts you down at most 0.94 blocks/tick, no effect icon, no fall damage, stops on landing; falling straight through into another portal is also safe | observed: tuned values tested in the Java fork | `entity_portal` grants on end-portal entry; `entity_tick_post` caps velocity (`rules::capped_fall_velocity`) and resets fall distance until landing, End only | rule:fall_speed_is_capped_and_nothing_else_changes | coded |
| B7 | End gateways link to their paired gateway instead of open ground near it, and are see-through | observed: Java fork (pair 96,75,0 <-> 1083,71,31 in log) | `player_teleport_end_gateway` + `EndGatewayTarget`; the view is blocked as B1 | | adapted |
| B8 | Arriving through a gateway does not bounce you straight back | assumed: the fix exists in the Java fork, still awaiting the player's verdict there | `player_teleport_end_gateway` guard: a repeat attempt within 600 ticks while still standing in the arrival gateway is cancelled; stepping out (and 30 ticks) clears it | | coded |
| B9 | An ender pearl thrown through a portal teleports its owner seamlessly, including into another dimension: no respawn screen, no world reload | observed: Java fork log-verified | `ender_pearl_teleport` hook + chunk-ticket preload (B11) | | todo |
| B10 | Cross-dimension `/tp` lands without a respawn screen or world reload; same-dimension `/tp` does not drop and reload all chunks | observed: Java fork (same-dimension reload bug found and fixed there) | `teleport_command` hook preloads the landing 3x3 today; the loading screen itself is engine behaviour (same wall as B2) | | adapted |
| B11 | Destination chunks are loaded before arrival (no standing-on-air beat, no pop-in at the far side) | observed: Java fork | chunk ticket controller (`register_ticket_controller` + transient forced tickets, released after 600 ticks); pearl landings preload 3x3 today, portal destinations follow with the crossing slice | | coded |
| B12 | A mob hit through a portal knows who hit it and chases back through | observed: Java fork, user-tested | `attack_entity` records the hit (the event does not name the attacker, so the nearest player is assumed); same level `mob.set_target`, other level `mob.move_to` the nearest registered portal frame so vanilla travel carries it over, re-checked every scan | | adapted |
| B13 | A hostile mob can spot the player through a portal (line of sight) and aggro | docs: Java fork README | sense/navigation API still to map | | adapted |
| B14 | Animals follow held food through a portal and can be fed through it | docs: Java fork README | `entity_interact` hook | | todo |
| B15 | A leashed mob follows its owner through portals, including upright ones (walks to a ground approach beside the portal, not into its centre) | observed: horizontal portals verified by the player; the upright-portal fix is unverified | leash/navigation API still to map | | todo |
| B16 | You can break and use blocks and hit entities through a portal; sounds carry through | docs: upstream wiki `portals.md` | sounds: `viewed_level_sound` relays far-side sounds through the nearest portal (inverse transform, distance volume) — coded; break/use through a portal still needs a through-portal raycast (not found yet) | | blocked |
| B17 | Portal-in-portal viewing (see an end portal through a nether portal) | docs: fork README | rendering recursion, blocked as B1 | | blocked |
| B18 | Same-level linked portals and mirrors (openings in one dimension) | docs: upstream wiki | `Passage` API: `register_passage`, `player_passage_cross`, client `cross_passage` (SDK `world/passage.rs`, book `how-to/passages.md` at the pin); gateway pairs register both ways and the client crosses on the eye/feet step (singleplayer; dedicated clients have no passage-list API yet) | rule:pairing_takes_nearest_first | coded |
| B19 | Settings for the behaviours above | docs: wiki `config-options.md` | `register_setting` with `SettingSpec::toggle` | | coded |
| B20 | Cut features stay cut: custom portal wand/stick, helper blocks, gravity-changing portals, no NeoForge build | docs: fork README | none needed | | dropped |

## Libraries

| Library | What this mod uses from it | Decision and reason |
|---|---|---|
| GravityChanger | nothing in this fork (removed there) | dropped |
| DimLib | dynamic dimensions in the Java fork | dropped for now; Horizon's own level/dimension APIs are the home when that slice comes |
| Cloth Config | Java config GUI | resolved by Horizon's mod settings (`register_setting`) |
| MidnightLib | DimLib's config backend upstream | dropped with DimLib |

## API gaps

| Rows | What is missing | Counterpart in NeoForge or Fabric | Request |
|---|---|---|---|
| B1, B4, B7, B17 | No hook renders another level (or a turned view of this one) through an opening | Java client level rendering + portal renderer mixins | draft: `mod API: render a second world view through a passage/portal` (not posted) |
| B2 | Cross-level passage crossing is refused `FarLevel` until clients can follow a player into another level (`world/passage.rs`) | Java seamless dimension change | check horizon#3775 (passages) before filing |
| B16 | No through-portal raycast for breaking/using/interacting found yet | Java block manipulation through portals | TBD |

## Compatibility

Only builds that were checked.

| Build | `check` and `fits` | Tests | Played |
|---|---|---|---|
| 0632bb989214233e82dcd837950a521c15d97d02 | `cargo horizon-mod check` pass (19 API items, portable); direct `build` packs a source-only `.hmod` (no MSVC SDK assets for a direct DLL build); launcher `native-build` (installed+enabled path) compiled `immersive_portals` into `native-0632bb9-10b32388cde1`, then slice 2 into `native-0632bb9-6259d4242ce6` (163 API items), slice 3 into `native-0632bb9-d69d370a3ada` (214 API items), slice 4 into `native-0632bb9-39a46313908f` (296 API items), slice 5 into `native-0632bb9-3984340ed4fa` (330 API items), left_out empty each time | `cargo test`: 13 passed | no |

## Debt

| What | What goes wrong if nobody returns to it |
|---|---|
| Cross-level passage crossing is engine-blocked | Seamless nether/end crossing and views wait on upstream |
| Gateway-bounce and upright-leash behaviours are unverified even in the Java fork | They ship as observed-with-fix-pending until played here |
