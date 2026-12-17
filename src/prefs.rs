//! Settings: where they live, the launcher page, and the move from Police Chase OST.
//!
//! In-game changes are saved in the mod's store (`mods\viper-vicefy\store.txt`). The launcher's
//! settings page writes `[mod]` keys in `mods/viper_vicefy.toml` plus `ui_rev`, a number that
//! changes on every save there; when the game starts with a `ui_rev` the store hasn't seen yet,
//! the page's values replace the stored ones. Otherwise the store wins, and `[mod]` only fills in
//! what was never saved.
//!
//! Police Chase OST (`viper_police_chase_ost.dll`) is now Vicefy's Chase Soundtrack. On the first
//! start, its settings (`mods\viper-police-chase-ost\settings.toml`, then
//! `mods/viper_police_chase_ost.toml`) and key bindings are carried over, and its music folder
//! (`mods\viper-police-chase-ost\tracks\`) stays in use where it exists. No files are moved.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viper::{Game, Mod};
use viper_rt::config::Config;

use crate::chase::{self, Chase};
use crate::files;
use crate::phone::{FavoriteList, Phone};

// Store keys of Vicefy v0.1 (unchanged) and the new ones.
const S_PHONE_ENABLED: &str = "vicefy.phone_enabled";
const S_REQ_HEADPHONES: &str = "vicefy.require_headphones";
const S_HUD: &str = "vicefy.now_playing_hud";
const S_AUTO_PAUSE: &str = "vicefy.auto_pause_env";
const S_VOLUME: &str = "vicefy.volume";
const S_STATION: &str = "vicefy.selected_station";
const S_FAVORITES: &str = "vicefy.favorites";
const S_STATIONS_FOLDER: &str = "vicefy.stations_folder";
const S_LIVE_CLOCK: &str = "vicefy.live_radio_clock";
const S_CUSTOM_SHUFFLE: &str = "vicefy.custom_shuffle";
const S_SPATIAL_CAR: &str = "vicefy.spatial_car_stereo";
const S_KEEP_CAR_RADIO: &str = "vicefy.keep_car_radio_on_exit";
const S_CUSTOM_STATION: &str = "vicefy.active_custom_station";
const S_UI_REV: &str = "vicefy.ui_rev";
const S_MIGRATED: &str = "vicefy.migrated_police_chase_ost";
const S_CHASE_ENABLED: &str = "chase.enabled";
const S_CHASE_FOLDER: &str = "chase.music_folder";
const S_CHASE_VOLUME: &str = "chase.volume";
const S_CHASE_FADE: &str = "chase.fade_out_ms";
const S_CHASE_SHUFFLE: &str = "chase.shuffle";
const S_CHASE_TIERS: &str = "chase.heat_tiers";
const S_CHASE_TOASTS: &str = "chase.toasts";

/// `[mod]` key (launcher page) -> store key.
const MOD_KEYS: &[(&str, &str)] = &[
    ("phone_enabled", S_PHONE_ENABLED),
    ("require_headphones", S_REQ_HEADPHONES),
    ("now_playing_hud", S_HUD),
    ("auto_pause", S_AUTO_PAUSE),
    ("phone_volume", S_VOLUME),
    ("stations_folder", S_STATIONS_FOLDER),
    ("live_radio_clock", S_LIVE_CLOCK),
    ("custom_shuffle", S_CUSTOM_SHUFFLE),
    ("spatial_car_stereo", S_SPATIAL_CAR),
    ("keep_car_radio_on_exit", S_KEEP_CAR_RADIO),
    ("chase_enabled", S_CHASE_ENABLED),
    ("chase_music_folder", S_CHASE_FOLDER),
    ("chase_volume", S_CHASE_VOLUME),
    ("chase_fade_out_ms", S_CHASE_FADE),
    ("chase_shuffle", S_CHASE_SHUFFLE),
    ("chase_heat_tiers", S_CHASE_TIERS),
    ("chase_toasts", S_CHASE_TOASTS),
];

/// Police Chase OST setting -> store key.
const LEGACY_KEYS: &[(&str, &str)] = &[
    ("enabled", S_CHASE_ENABLED),
    ("music_folder", S_CHASE_FOLDER),
    ("volume", S_CHASE_VOLUME),
    ("fade_out_ms", S_CHASE_FADE),
    ("shuffle", S_CHASE_SHUFFLE),
    ("heat_tiers", S_CHASE_TIERS),
    ("toasts", S_CHASE_TOASTS),
];

pub const KEY_PLAY_PAUSE: &str = "vicefy_play_pause";
pub const KEY_NEXT_TRACK: &str = "vicefy_next_track";
/// Plain number-pad keys (see `hotkeys`); Alt+P / Alt+N before 0.2.2.
pub const DEFAULT_PLAY_PAUSE: &str = "Numpad7";
pub const DEFAULT_NEXT_TRACK: &str = "Numpad8";

/// Police Chase OST action -> Vicefy action.
const LEGACY_ACTIONS: &[(&str, &str)] = &[
    ("toggle_chase_ost", "chase_toggle"),
    ("next_track", "chase_next_track"),
    ("volume_up", "chase_volume_up"),
    ("volume_down", "chase_volume_down"),
    ("reload_folder", "chase_reload_folder"),
];

const OWN_TOML: &str = "mods\\viper_vicefy.toml";
const OWN_DLL: &str = "mods\\viper_vicefy.dll";
const LEGACY_TOML: &str = "mods\\viper_police_chase_ost.toml";
const LEGACY_SETTINGS: &str = "mods\\viper-police-chase-ost\\settings.toml";

/// The `[mod]` values as the game started with them.
#[derive(Default)]
pub struct ModConfig {
    values: Vec<(&'static str, String)>,
    ui_rev: Option<String>,
}

impl ModConfig {
    pub fn read(m: &Mod) -> Self {
        let values = MOD_KEYS
            .iter()
            .filter_map(|&(key, store_key)| m.setting(key).map(|v| (store_key, v.trim().to_string())))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        let ui_rev = m.setting("ui_rev").map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        Self { values, ui_rev }
    }
}

/// Merges the store, the `[mod]` values and the old mod's settings into the store (see the module
/// docs). Returns a notice for the player when Police Chase OST settings were carried over.
pub fn prepare(g: &Game<'_>, cfg: &ModConfig) -> Option<String> {
    let store = g.store();
    let notice = if store.get(S_MIGRATED).is_none() {
        let n = migrate_police_chase_ost(g);
        let _ = store.set(S_MIGRATED, "1");
        n
    } else {
        None
    };
    let page_saved = cfg.ui_rev.is_some() && cfg.ui_rev.as_deref() != store.get(S_UI_REV).as_deref();
    for (key, value) in &cfg.values {
        if page_saved || store.get(key).is_none() {
            let _ = store.set(key, value);
        }
    }
    if let Some(rev) = &cfg.ui_rev {
        let _ = store.set(S_UI_REV, rev);
    }
    notice
}

pub fn load(g: &Game<'_>, phone: &mut Phone, chase: &mut Chase) {
    let s = g.store();
    let flag = |k: &str| s.get(k).and_then(|v| viper_rt::config::parse_bool(&v));
    let num = |k: &str| s.get(k).and_then(|v| viper_rt::config::parse_u64(&v));
    if let Some(v) = flag(S_PHONE_ENABLED) {
        phone.enabled = v;
    }
    if let Some(v) = flag(S_REQ_HEADPHONES) {
        phone.require_headphones = v;
    }
    if let Some(v) = flag(S_HUD) {
        phone.now_playing_hud = v;
    }
    if let Some(v) = flag(S_AUTO_PAUSE) {
        phone.auto_pause_env = v;
    }
    if let Some(v) = num(S_VOLUME) {
        phone.volume = v.min(100) as u8;
    }
    if let Some(raw) = s.get(S_FAVORITES) {
        phone.favorites = FavoriteList::parse(&raw);
    }
    if let Some(v) = s.get(S_STATIONS_FOLDER).filter(|v| !v.trim().is_empty()) {
        phone.stations_folder = v.trim().to_string();
    }
    if let Some(v) = flag(S_LIVE_CLOCK) {
        phone.live_radio_clock = v;
    }
    if let Some(v) = flag(S_CUSTOM_SHUFFLE) {
        phone.custom_shuffle = v;
    }
    if let Some(v) = flag(S_SPATIAL_CAR) {
        phone.spatial_car_stereo = v;
    }
    if let Some(v) = flag(S_KEEP_CAR_RADIO) {
        phone.keep_car_radio_on_exit = v;
    }
    if let Some(v) = flag(S_CHASE_ENABLED) {
        chase.enabled = v;
    }
    if let Some(v) = s.get(S_CHASE_FOLDER).filter(|v| !v.trim().is_empty()) {
        chase.music_folder = v.trim().to_string();
    }
    if let Some(v) = num(S_CHASE_VOLUME) {
        chase.volume = v.min(100) as u8;
    }
    if let Some(v) = num(S_CHASE_FADE) {
        chase.fade_out_ms = v.min(chase::MAX_FADE_MS);
    }
    if let Some(v) = flag(S_CHASE_SHUFFLE) {
        chase.shuffle = v;
    }
    if let Some(v) = flag(S_CHASE_TIERS) {
        chase.heat_tiers = v;
    }
    if let Some(v) = flag(S_CHASE_TOASTS) {
        chase.toasts = v;
    }
}

/// The GTA VI radio station Vicefy last tuned to.
pub fn saved_station(g: &Game<'_>) -> Option<u32> {
    g.store().get_i64(S_STATION).filter(|&h| h > 0 && h <= u32::MAX as i64).map(|h| h as u32)
}

/// The custom station name Vicefy last tuned to.
pub fn saved_custom_station(g: &Game<'_>) -> Option<String> {
    g.store().get(S_CUSTOM_STATION).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "true"
    } else {
        "false"
    }
}

pub fn save_phone(g: &Game<'_>, p: &Phone) {
    let s = g.store();
    let _ = s.set(S_PHONE_ENABLED, yes_no(p.enabled));
    let _ = s.set(S_REQ_HEADPHONES, yes_no(p.require_headphones));
    let _ = s.set(S_HUD, yes_no(p.now_playing_hud));
    let _ = s.set(S_AUTO_PAUSE, yes_no(p.auto_pause_env));
    let _ = s.set(S_VOLUME, p.volume);
    let _ = s.set(S_FAVORITES, p.favorites.serialize());
    let _ = s.set(S_STATIONS_FOLDER, &p.stations_folder);
    let _ = s.set(S_LIVE_CLOCK, yes_no(p.live_radio_clock));
    let _ = s.set(S_CUSTOM_SHUFFLE, yes_no(p.custom_shuffle));
    let _ = s.set(S_SPATIAL_CAR, yes_no(p.spatial_car_stereo));
    let _ = s.set(S_KEEP_CAR_RADIO, yes_no(p.keep_car_radio_on_exit));
    if let Some(st) = p.current_custom_station() {
        let _ = s.set(S_CUSTOM_STATION, &st.name);
    }
    if let Some(st) = p.catalog.current() {
        let _ = s.set(S_STATION, st.hash);
    }
}

pub fn save_chase(g: &Game<'_>, c: &Chase) {
    let s = g.store();
    let _ = s.set(S_CHASE_ENABLED, yes_no(c.enabled));
    let _ = s.set(S_CHASE_FOLDER, &c.music_folder);
    let _ = s.set(S_CHASE_VOLUME, c.volume);
    let _ = s.set(S_CHASE_FADE, c.fade_out_ms);
    let _ = s.set(S_CHASE_SHUFFLE, yes_no(c.shuffle));
    let _ = s.set(S_CHASE_TIERS, yes_no(c.heat_tiers));
    let _ = s.set(S_CHASE_TOASTS, yes_no(c.toasts));
}

// --- Police Chase OST --------------------------------------------------------------------------

/// Folders that may hold `mods\`: every candidate root across `viper.exe` and `viper.asi`.
fn base_dirs() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for d in files::all_candidate_roots()
        .into_iter()
        .chain([viper::files::game_folder()])
    {
        let d = files::normalize_dir(&d);
        if !d.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&d)) {
            out.push(d);
        }
    }
    out
}

fn read_first(rel: &str) -> Option<String> {
    base_dirs().iter().find_map(|b| files::read_text(&files::join_path(b, rel)))
}

/// The old mod's effective settings: its saved `settings.toml` over its `.toml` file.
pub fn legacy_settings(saved: Option<&str>, toml: Option<&str>) -> Vec<(&'static str, String)> {
    let saved = saved.map(|t| Config::parse(t).0);
    let toml = toml.map(|t| Config::parse(t).0);
    LEGACY_KEYS
        .iter()
        .filter_map(|&(old, new)| {
            let key = format!("mod.{old}");
            let v = saved.as_ref().and_then(|c| c.get(&key)).or_else(|| toml.as_ref().and_then(|c| c.get(&key)))?;
            let v = v.trim();
            (!v.is_empty()).then(|| (new, v.to_string()))
        })
        .collect()
}

/// Key bindings the old mod had that Vicefy's file lacks, under Vicefy's action names.
pub fn legacy_bindings(old_toml: &str, own: &Config) -> Vec<(&'static str, String)> {
    let (old, _) = Config::parse(old_toml);
    LEGACY_ACTIONS
        .iter()
        .filter_map(|&(from, to)| {
            let v = old.get(&format!("keys.{from}"))?.trim();
            let bound = !v.is_empty() && !v.eq_ignore_ascii_case("none");
            (bound && own.get(&format!("keys.{to}")).is_none()).then(|| (to, v.to_string()))
        })
        .collect()
}

fn migrate_police_chase_ost(g: &Game<'_>) -> Option<String> {
    let saved = read_first(LEGACY_SETTINGS);
    let toml = read_first(LEGACY_TOML);
    let mut values = legacy_settings(saved.as_deref(), toml.as_deref());
    let legacy = files::resolve_library_folder(
        chase::LEGACY_FOLDER,
        chase::LEGACY_FOLDER,
        files::LibraryKind::Chase,
        false,
    );
    let had_folder = files::dir_exists(&legacy.path);
    if had_folder && !values.iter().any(|(k, _)| *k == S_CHASE_FOLDER) {
        values.push((S_CHASE_FOLDER, chase::LEGACY_FOLDER.to_string()));
    }
    if values.is_empty() && toml.is_none() {
        return None;
    }
    let store = g.store();
    for (key, value) in &values {
        if store.get(key).is_none() {
            let _ = store.set(key, value);
        }
    }
    if let Some(old) = &toml {
        seed_keys(|own| legacy_bindings(old, own));
    }
    vlog!("vicefy: carried over {} Police Chase OST setting(s)", values.len());
    let folder = values.iter().find(|(k, _)| *k == S_CHASE_FOLDER).map(|(_, v)| v.clone());
    Some(match folder {
        Some(f) => {
            let resolved = files::resolve_library_folder(&f, chase::DEFAULT_FOLDER, files::LibraryKind::Chase, false);
            format!(
                "Vicefy: Police Chase OST is now Vicefy's Chase Soundtrack. Your settings came along; tracks still play from {}",
                files::short_display_path(&resolved.path, resolved.root.as_deref())
            )
        }
        None => "Vicefy: Police Chase OST is now Vicefy's Chase Soundtrack. Your settings came along.".to_string(),
    })
}

// --- Key bindings in mods/viper_vicefy.toml ----------------------------------------------------

/// Adds missing `[keys]` entries to Vicefy's file, so the launcher's Key Bindings tab lists them.
/// Never changes a binding that is there. `extra` adds more (e.g. carried-over ones).
pub fn seed_keys(extra: impl Fn(&Config) -> Vec<(&'static str, String)>) {
    for base in base_dirs() {
        let toml_path = files::join_path(&base, OWN_TOML);
        let exists = files::read_text(&toml_path);
        // Only folders that have Vicefy: the game folder, or the executable's folder.
        if exists.is_none() && !files::file_exists(&files::join_path(&base, OWN_DLL)) {
            continue;
        }
        let text = exists.unwrap_or_default();
        if let Some(updated) = seeded_toml(&text, &extra) {
            files::write_text(&toml_path, &updated);
        }
    }
}

pub fn seeded_toml(existing: &str, extra: &impl Fn(&Config) -> Vec<(&'static str, String)>) -> Option<String> {
    let (mut cfg, _) = Config::parse(existing);
    let mut add: Vec<(&str, String)> = Vec::new();
    for (k, v) in [(KEY_PLAY_PAUSE, DEFAULT_PLAY_PAUSE), (KEY_NEXT_TRACK, DEFAULT_NEXT_TRACK)] {
        if cfg.get(&format!("keys.{k}")).is_none() {
            add.push((k, v.to_string()));
        }
    }
    add.extend(extra(&cfg));
    if add.is_empty() {
        return None;
    }
    for (k, v) in add {
        cfg.set(&format!("keys.{k}"), &v);
    }
    Some(cfg.to_toml())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeding_keeps_user_bindings() {
        let none = |_: &Config| Vec::new();
        let seeded = seeded_toml("", &none).expect("fresh file is seeded");
        let (cfg, _) = Config::parse(&seeded);
        assert_eq!(cfg.get("keys.vicefy_play_pause"), Some(DEFAULT_PLAY_PAUSE));
        assert_eq!(cfg.get("keys.vicefy_next_track"), Some(DEFAULT_NEXT_TRACK));
        assert!(seeded_toml(&seeded, &none).is_none());
        let custom = "[keys]\nmenu = \"F8\"\nvicefy_play_pause = \"Ctrl+P\"\n\n[mod]\nfoo = \"bar\"\n";
        let (cfg, _) = Config::parse(&seeded_toml(custom, &none).unwrap());
        assert_eq!(cfg.get("keys.menu"), Some("F8"));
        assert_eq!(cfg.get("keys.vicefy_play_pause"), Some("Ctrl+P"));
        assert_eq!(cfg.get("keys.vicefy_next_track"), Some(DEFAULT_NEXT_TRACK));
        assert_eq!(cfg.get("mod.foo"), Some("bar"));
    }

    #[test]
    fn police_chase_ost_settings_carry_over() {
        let saved = "[mod]\nvolume = 55\nshuffle = false\n";
        let toml = "[keys]\nmenu = \"F10\"\nnext_track = \"Ctrl+N\"\nvolume_up = \"none\"\n\n[mod]\nvolume = 90\nmusic_folder = \"E:\\\\Chase\"\nfade_out_ms = 4000\n";
        let v = legacy_settings(Some(saved), Some(toml));
        let get = |k: &str| v.iter().find(|(key, _)| *key == k).map(|(_, v)| v.as_str());
        assert_eq!(get(S_CHASE_VOLUME), Some("55"), "saved settings win over the .toml");
        assert_eq!(get(S_CHASE_SHUFFLE), Some("false"));
        assert_eq!(get(S_CHASE_FADE), Some("4000"));
        assert!(get(S_CHASE_FOLDER).is_some_and(|f| f.contains("Chase")));
        assert_eq!(get(S_CHASE_ENABLED), None);

        let (own, _) = Config::parse("[keys]\nchase_volume_down = \"F2\"\n");
        let keys = legacy_bindings(toml, &own);
        assert_eq!(keys, alloc::vec![("chase_next_track", "Ctrl+N".to_string())], "menu and unbound keys are not carried");
        let with = seeded_toml("", &|c: &Config| legacy_bindings(toml, c)).unwrap();
        let (cfg, _) = Config::parse(&with);
        assert_eq!(cfg.get("keys.chase_next_track"), Some("Ctrl+N"));
    }
}
