//! Immersive Portals for Horizon: see-through nether and end portals with
//! seamless travel, written fresh in Rust against the pinned Horizon SDK.
//! The behaviour list and the plan live in PORT.md; the portal maths lives in
//! `rules`, hooks only translate.

pub mod rules;

use mod_api::{Hooks, Registrar, RegistrationContext, SettingSpec};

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

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, registrar: &mut dyn Registrar, _cx: &RegistrationContext) {
        for (key, label, default) in SETTINGS {
            let _ = registrar.register_setting(SettingSpec::toggle(key, label, default));
        }
    }
}
