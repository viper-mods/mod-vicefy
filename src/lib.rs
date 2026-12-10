//! Vicefy (`viper_vicefy` v0.1.0) — In-Game Phone Music Streaming App for GTA VI (VIper).
//!
//! A GTA-satire Spotify / Apple Music clone built on verified GTA VI `1.0.2.1` APIs:
//! - **GTA VI Radio Station Catalog & Focus**:
//!   - Enumerates all live unlocked GTA VI radio stations via verified `AUDIO::` commands
//!     (`UNLOCKED_RADIO_STATION_COUNT`, `RADIO_STATION_NAME`, `PLAYER_RADIO_STATION_NAME`,
//!     `PLAYER_RADIO_STATION_INDEX`, `LOCK_RADIO_STATION`, `UNLOCK_RADIO_STATION`) and resolves
//!     their real localized names from GTA VI's text table (`g.text(hash)`).
//!   - Pick any station, favorite stations, cycle tracks/stations with **Next Track (`Alt+N`)**,
//!     and toggle **Play / Pause (`Alt+P`)**.
//! - **On-Foot & Anywhere Local Music Streaming (Optional Bring-Your-Own `.mp3` / `.wav`)**:
//!   - Drop `.mp3` or `.wav` tracks into `<game>\mods\viper-vicefy\music\` to stream your own
//!     library on foot AND in vehicles via zero-import PEB-resolved `winmm.dll!mciSendStringW`.
//!   - Works seamlessly out of the box with GTA VI's radio stations even with zero local files!
//! - **Optional "Require Headphones / AirPods" Mode (default Off)**:
//!   - Reads GTA VI's verified wardrobe catalog (`kind == 0xBCC9_A791`, `"headphones"`) and checks
//!     `Outfit::of(g, &me)` to see whether your character is wearing headphones/earbuds on foot.
//!   - Never blocks car stereo playback inside vehicles.
//!   - Includes a one-click **`Equip / Toggle Headphones`** helper right inside the Vicefy menu!
//! - **Sleek Vicefy Now Playing HUD Banner** (default On) + **Auto-Pause in Cutscenes / Water**
//!   (default On) + persisted favorites & settings via `g.store()`.
//! - **Auto-seeded Launcher Key Bindings**:
//!   - Standardized `m.mod_menu(...)` (VIper Launcher auto-assigns a free `F5`–`F12` key).
//!   - Auto-seeds `vicefy_play_pause = "Alt+P"` and `vicefy_next_track = "Alt+N"` into
//!     `mods/viper_vicefy.toml` under `[keys]` without overwriting user-configured bindings.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

mod audio_backend;

#[cfg(not(test))]
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use audio_backend::{
    ensure_dir_all, is_audio_available, join_path, mci_is_playing, mci_pause, mci_play,
    mci_resume, mci_set_volume, mci_stop_and_close, resolve_game_dir, scan_audio_dir, LocalTrack,
};
use viper::appearance::{Item, Outfit};
use viper::audio::{self, RadioStation};
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Chord, Flow, Game, GameEvent, Key, Mod, Result};
use viper_rt::config::Config;
#[cfg(not(test))]
use viper_rt::engine::rd;
#[cfg(not(test))]
use viper_rt::link::game_addr;
#[cfg(not(test))]
use viper_rt::sys;

#[cfg(not(test))]
viper::register!(register);

const MOD_VERSION: &str = "0.1.0";

/// Default hotkeys seeded into `mods/viper_vicefy.toml` under `[keys]`.
const DEFAULT_KEY_PLAY_PAUSE: &str = "Alt+P";
const DEFAULT_KEY_NEXT_TRACK: &str = "Alt+N";

/// Default relative folder for optional local `.mp3` / `.wav` tracks.
const LOCAL_MUSIC_REL: &str = "mods\\viper-vicefy\\music";

/// Verified GTA VI 1.0.2.1 HUD frontend sound set & cue hashes.
const MENU_SOUNDS: u32 = 0xC39B_8368;
const SOUND_OK: u32 = 0x2290_93E8;
const SOUND_NO: u32 = 0x9437_2832;

/// Verified GTA VI 1.0.2.1 wardrobe catalog constants (same signature-checked table as
/// `outfit-lock` and `appearance_menu`).
const PIECES_GLOBAL: u32 = 0x0AB5_66C0;
const PIECES_SITE: u32 = 0x041A_8CA2;
const PIECES_SITE_BYTES: [u8; 7] = [0x48, 0x8b, 0x0d, 0x67, 0x60, 0x85, 0x05];
const PIECE_SIZE: usize = 0x58;
const PIECE_PARENT: usize = 0x04;
const PIECE_KIND: usize = 0x18;
/// Verified GTA VI wardrobe `kind` hash for `"headphones"`.
const KIND_HEADPHONES: u32 = 0xBCC9_A791;

/// Background poll cadence (ms).
const POLL_INTERVAL_MS: u64 = 450;
/// Duration (ms) for Vicefy's unobtrusive Now Playing HUD banner.
const HUD_BANNER_MS: u32 = 4200;
/// Water submersion margin (m) above water surface.
const WATER_SURFACE_MARGIN_M: f32 = 0.35;
/// Maximum persisted favorite stations.
const MAX_FAVORITES: usize = 32;

// Store keys (`g.store()`).
const KEY_REQ_HEADPHONES: &str = "vicefy.require_headphones";
const KEY_NOW_PLAYING_HUD: &str = "vicefy.now_playing_hud";
const KEY_AUTO_PAUSE_ENV: &str = "vicefy.auto_pause_env";
const KEY_VOLUME: &str = "vicefy.volume";
const KEY_SELECTED_STATION: &str = "vicefy.selected_station";
const KEY_FAVORITES: &str = "vicefy.favorites";

const VOLUME_STEPS: &[u8] = &[20, 40, 60, 75, 90, 100];

// Menu page IDs.
const PAGE_MAIN: u32 = 0;
const PAGE_STATIONS: u32 = 1;
const PAGE_FAVORITES: u32 = 2;
const PAGE_LOCAL: u32 = 3;

// Main page row indices.
const ROW_STATUS: usize = 0;
const ROW_PLAY_PAUSE: usize = 1;
const ROW_NEXT: usize = 2;
const ROW_STATIONS: usize = 3;
const ROW_FAVORITES: usize = 4;
const ROW_LOCAL: usize = 5;
const ROW_EQUIP_HP: usize = 6;
const ROW_REQ_HP: usize = 7;
const ROW_HUD: usize = 8;
const ROW_AUTO_PAUSE: usize = 9;

// ---------------------------------------------------------------------------
// Pure testable domain logic
// ---------------------------------------------------------------------------

/// A discovered GTA VI radio station entry.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StationEntry {
    hash: u32,
    name: String,
}

/// Reason Vicefy playback is currently gated or paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PauseReason {
    /// Player manually paused (or hasn't started yet).
    Manual,
    /// Blocked on foot because `Require Headphones / AirPods` is On.
    NoHeadphones,
    /// Auto-paused during a cutscene or while in water.
    Environment,
}

/// High-level playback state machine (testable on host without game runtime).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackState {
    Stopped,
    Playing,
    Paused(PauseReason),
}

impl PlaybackState {
    fn is_playing(self) -> bool {
        matches!(self, Self::Playing)
    }

    #[cfg(test)]
    fn is_auto_paused(self) -> bool {
        matches!(
            self,
            Self::Paused(PauseReason::NoHeadphones | PauseReason::Environment)
        )
    }
}

/// Result of checking whether Vicefy is permitted to play in the current context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackGate {
    Allowed,
    BlockedNoHeadphones,
    BlockedEnvironment,
}

/// Pure gating evaluator:
/// - In a vehicle, headphones are NEVER required (car stereo).
/// - On foot, if `require_headphones` is true and `!wearing_headphones`, playback is blocked.
/// - If `auto_pause_env` is true and `(in_cutscene || in_water)`, playback is auto-paused.
fn evaluate_playback_gate(
    require_headphones: bool,
    auto_pause_env: bool,
    in_vehicle: bool,
    wearing_headphones: bool,
    in_cutscene: bool,
    in_water: bool,
) -> PlaybackGate {
    if auto_pause_env && (in_cutscene || in_water) {
        return PlaybackGate::BlockedEnvironment;
    }
    if require_headphones && !in_vehicle && !wearing_headphones {
        return PlaybackGate::BlockedNoHeadphones;
    }
    PlaybackGate::Allowed
}

/// Pure state transition on user Play / Pause toggle.
fn transition_play_pause(
    current: PlaybackState,
    gate: PlaybackGate,
) -> (PlaybackState, bool) {
    match current {
        PlaybackState::Playing => (PlaybackState::Paused(PauseReason::Manual), true),
        PlaybackState::Stopped | PlaybackState::Paused(_) => match gate {
            PlaybackGate::Allowed => (PlaybackState::Playing, true),
            PlaybackGate::BlockedNoHeadphones => {
                (PlaybackState::Paused(PauseReason::NoHeadphones), false)
            }
            PlaybackGate::BlockedEnvironment => {
                (PlaybackState::Paused(PauseReason::Environment), false)
            }
        },
    }
}

/// Pure tick transition when environment or headphone state changes.
/// Preserves `PauseReason::Manual` so a user-paused session never unexpectedly resumes.
fn transition_on_gate_change(current: PlaybackState, gate: PlaybackGate) -> PlaybackState {
    match (current, gate) {
        (PlaybackState::Playing, PlaybackGate::BlockedNoHeadphones) => {
            PlaybackState::Paused(PauseReason::NoHeadphones)
        }
        (PlaybackState::Playing, PlaybackGate::BlockedEnvironment) => {
            PlaybackState::Paused(PauseReason::Environment)
        }
        (PlaybackState::Paused(PauseReason::NoHeadphones | PauseReason::Environment), PlaybackGate::Allowed) => {
            PlaybackState::Playing
        }
        (PlaybackState::Paused(PauseReason::NoHeadphones), PlaybackGate::BlockedEnvironment) => {
            PlaybackState::Paused(PauseReason::Environment)
        }
        (PlaybackState::Paused(PauseReason::Environment), PlaybackGate::BlockedNoHeadphones) => {
            PlaybackState::Paused(PauseReason::NoHeadphones)
        }
        _ => current,
    }
}

/// Catalog of GTA VI radio stations with wrap-around cycling (skipping `OFF`).
#[derive(Clone, Debug, Default)]
struct StationCatalog {
    stations: Vec<StationEntry>,
    selected_idx: Option<usize>,
}

impl StationCatalog {
    fn set_stations(&mut self, stations: Vec<StationEntry>, preferred_hash: Option<u32>) {
        let prev_hash = preferred_hash.or_else(|| self.current().map(|s| s.hash));
        self.stations = stations;
        if self.stations.is_empty() {
            self.selected_idx = None;
            return;
        }
        if let Some(h) = prev_hash {
            if let Some(pos) = self.stations.iter().position(|s| s.hash == h) {
                self.selected_idx = Some(pos);
                return;
            }
        }
        let off_hash = RadioStation::named("OFF").hash();
        let first_playable = self
            .stations
            .iter()
            .position(|s| s.hash != off_hash)
            .unwrap_or(0);
        self.selected_idx = Some(first_playable);
    }

    fn current(&self) -> Option<&StationEntry> {
        self.selected_idx.and_then(|i| self.stations.get(i))
    }

    fn select_by_hash(&mut self, hash: u32) -> Option<&StationEntry> {
        let pos = self.stations.iter().position(|s| s.hash == hash)?;
        self.selected_idx = Some(pos);
        self.stations.get(pos)
    }

    /// Advances to the next station in the catalog (wrapping around, skipping `OFF` when other
    /// stations exist).
    fn next_station(&mut self) -> Option<&StationEntry> {
        let len = self.stations.len();
        if len == 0 {
            return None;
        }
        let off_hash = RadioStation::named("OFF").hash();
        let start = self.selected_idx.map_or(0, |i| (i + 1) % len);
        for offset in 0..len {
            let idx = (start + offset) % len;
            if self.stations[idx].hash != off_hash || len == 1 {
                self.selected_idx = Some(idx);
                return self.stations.get(idx);
            }
        }
        self.selected_idx = Some(start);
        self.stations.get(start)
    }
}

/// Deduplicated, capped list of favorite station hashes persisted in `g.store()`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FavoriteList {
    hashes: Vec<u32>,
}

impl FavoriteList {
    fn contains(&self, hash: u32) -> bool {
        self.hashes.contains(&hash)
    }

    /// Adds `hash` if non-zero and not already present. Returns `true` if added.
    fn add(&mut self, hash: u32) -> bool {
        if hash == 0 || self.hashes.contains(&hash) || self.hashes.len() >= MAX_FAVORITES {
            return false;
        }
        self.hashes.push(hash);
        true
    }

    /// Removes `hash`. Returns `true` if removed.
    fn remove(&mut self, hash: u32) -> bool {
        let before = self.hashes.len();
        self.hashes.retain(|&h| h != hash);
        self.hashes.len() != before
    }

    /// Toggles `hash` in favorites. Returns `true` if now favorited, `false` if removed.
    fn toggle(&mut self, hash: u32) -> bool {
        if self.contains(hash) {
            self.remove(hash);
            false
        } else {
            self.add(hash)
        }
    }

    fn serialize(&self) -> String {
        let mut out = String::new();
        for (i, &h) in self.hashes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!("{h:08X}"));
        }
        out
    }

    fn parse(raw: &str) -> Self {
        let mut list = Self::default();
        for part in raw.split(',') {
            let trimmed = part.trim().trim_start_matches("0x").trim_start_matches("0X");
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(h) = u32::from_str_radix(trimmed, 16) {
                list.add(h);
            }
        }
        list
    }
}

/// Formats the sleek Vicefy phone-app style Now Playing HUD banner.
fn format_hud_banner(
    state: PlaybackState,
    title: &str,
    in_vehicle: bool,
    wearing_headphones: bool,
) -> String {
    let device = if in_vehicle {
        "Car Stereo"
    } else if wearing_headphones {
        "Headphones"
    } else {
        "Phone Speaker"
    };
    match state {
        PlaybackState::Playing => format!("Vicefy | Playing: {title} [{device}]"),
        PlaybackState::Paused(PauseReason::NoHeadphones) => {
            "Vicefy | Paused — Put on headphones/earbuds to listen!".to_string()
        }
        PlaybackState::Paused(PauseReason::Environment) => {
            format!("Vicefy | Auto-Paused: {title}")
        }
        PlaybackState::Paused(PauseReason::Manual) | PlaybackState::Stopped => {
            format!("Vicefy | Paused: {title}")
        }
    }
}

// ---------------------------------------------------------------------------
// VIper Launcher Key Bindings TOML seeding (`mods/viper_vicefy.toml`)
// ---------------------------------------------------------------------------

/// Seeds missing `[keys]` entries (`vicefy_play_pause = "Alt+P"`, `vicefy_next_track = "Alt+N"`)
/// into `mods/viper_vicefy.toml` so VIper Launcher's Key Bindings tab displays and lets users
/// rebind them alongside `menu`. Never overwrites existing user bindings or `[mod]` settings.
fn seed_missing_keybindings_toml(existing: &str) -> Option<String> {
    let (mut cfg, _) = Config::parse(existing);
    let mut changed = false;
    if cfg.get("keys.vicefy_play_pause").is_none() {
        cfg.set("keys.vicefy_play_pause", DEFAULT_KEY_PLAY_PAUSE);
        changed = true;
    }
    if cfg.get("keys.vicefy_next_track").is_none() {
        cfg.set("keys.vicefy_next_track", DEFAULT_KEY_NEXT_TRACK);
        changed = true;
    }
    changed.then(|| cfg.to_toml())
}

#[cfg(not(test))]
fn parent_wide_dir(dir: &[u16]) -> Option<Vec<u16>> {
    let mut len = dir.len();
    while len > 0 && (dir[len - 1] == b'\\' as u16 || dir[len - 1] == b'/' as u16) {
        len -= 1;
    }
    if len == 0 {
        return None;
    }
    let cut = dir[..len]
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)?;
    Some(dir[..=cut].to_vec())
}

#[cfg(not(test))]
fn seed_keybindings_in_dir(base_dir: &[u16]) {
    if base_dir.is_empty() {
        return;
    }
    let mods_dir = sys::WidePath::join(&[base_dir], "mods");
    if sys::file_attributes(&mods_dir).is_none() {
        return;
    }
    let toml_path = sys::WidePath::join(&[base_dir], "mods\\viper_vicefy.toml");
    let existing = sys::read_file(&toml_path, 64 * 1024)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    if let Some(updated) = seed_missing_keybindings_toml(&existing) {
        let _ = sys::write_file_atomic(&toml_path, updated.as_bytes());
    }
}

#[cfg(not(test))]
fn ensure_launcher_keybindings_seeded() {
    let dir = sys::exe_dir();
    if dir.is_empty() {
        return;
    }
    seed_keybindings_in_dir(&dir);
    if let Some(parent) = parent_wide_dir(&dir) {
        let parent_dll = sys::WidePath::join(&[&parent], "mods\\viper_vicefy.dll");
        if sys::file_attributes(&parent_dll).is_some() {
            seed_keybindings_in_dir(&parent);
        }
    }
}

// ---------------------------------------------------------------------------
// Verified GTA VI 1.0.2.1 Wardrobe Headphones Catalog Reader
// ---------------------------------------------------------------------------

#[cfg(not(test))]
#[derive(Default)]
struct SafeMem {
    lo: usize,
    hi: usize,
}

#[cfg(not(test))]
impl SafeMem {
    fn ok(&mut self, at: usize, len: usize) -> bool {
        if !(0x1_0000..0x7FFF_FFFE_0000).contains(&at) {
            return false;
        }
        let end = at + len;
        let mut p = at;
        while p < end {
            if !(self.lo..self.hi).contains(&p) {
                match sys::query(p) {
                    Some(r) if r.readable() => (self.lo, self.hi) = (r.base, r.base + r.size),
                    _ => return false,
                }
            }
            if self.hi <= p {
                return false;
            }
            p = self.hi;
        }
        true
    }

    fn get<T: Copy>(&mut self, at: usize) -> Option<T> {
        self.ok(at, core::mem::size_of::<T>()).then(|| unsafe { rd(at) })
    }
}

/// Scans GTA VI's read-only wardrobe catalog (`PIECES_GLOBAL`) and returns all verified
/// item hashes whose `kind` (or ancestor `kind`) is `0xBCC9_A791` (`"headphones"`).
#[cfg(not(test))]
fn load_headphone_hashes() -> Vec<u32> {
    let mut m = SafeMem::default();
    let Some(site) = m.get::<[u8; 7]>(game_addr(PIECES_SITE)) else {
        return Vec::new();
    };
    if site != PIECES_SITE_BYTES {
        viper::log!("vicefy: wardrobe catalog signature mismatch; headphones check disabled");
        return Vec::new();
    }
    let Some(t) = m.get::<usize>(game_addr(PIECES_GLOBAL)) else {
        return Vec::new();
    };
    if m.get::<u8>(t + 0x28) != Some(1) {
        return Vec::new();
    }
    let (Some(records), Some(raw_n), Some(groups)) = (
        m.get::<usize>(t + 0x10),
        m.get::<u32>(t + 0x18),
        m.get::<usize>(t + 0x20),
    ) else {
        return Vec::new();
    };
    let n = (raw_n & 0x0FFF_FFFF) as usize;
    if !n.is_power_of_two() || n > 0x1_0000 {
        return Vec::new();
    }

    let mut recs: BTreeMap<u32, usize> = BTreeMap::new();
    for g in 0..n {
        let base = groups + g * 0xD0;
        let Some(ctrl) = m.get::<[u8; 16]>(base) else {
            break;
        };
        for (i, c) in ctrl.iter().enumerate() {
            if *c >= 0x80 {
                continue;
            }
            let Some([hash, index]) = m.get::<[u32; 2]>(base + 0x10 + 12 * i) else {
                continue;
            };
            let rec = records + index as usize * PIECE_SIZE;
            if (index as usize) < n * 16 && m.get::<u32>(rec) == Some(hash) {
                recs.insert(hash, rec);
            }
        }
    }

    let mut headphones = Vec::new();
    for (&hash, &rec) in &recs {
        let mut at = Some(rec);
        for _ in 0..8 {
            let Some(r) = at else { break };
            if let Some(k) = m.get::<u32>(r + PIECE_KIND) {
                if k != 0 {
                    if k == KIND_HEADPHONES {
                        headphones.push(hash);
                    }
                    break;
                }
            }
            at = m
                .get::<u32>(r + PIECE_PARENT)
                .filter(|h| *h != 0)
                .and_then(|h| recs.get(&h).copied());
        }
    }
    headphones.sort_unstable();
    headphones.dedup();
    headphones
}

#[cfg(test)]
fn load_headphone_hashes() -> Vec<u32> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Runtime State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceMode {
    /// GTA VI in-game radio stations (verified `AUDIO::` natives).
    Radio,
    /// Local `.mp3` / `.wav` library in `mods\viper-vicefy\music\` via MCI.
    Local,
}

struct VicefyState {
    // Persisted settings
    require_headphones: bool,
    now_playing_hud: bool,
    auto_pause_env: bool,
    volume: u8,
    favorites: FavoriteList,

    // Playback state
    playback: PlaybackState,
    source: SourceMode,
    catalog: StationCatalog,
    /// Station hashes temporarily locked by Vicefy's station focus (restored on pause/unload).
    locked_by_us: Vec<u32>,
    /// Local `.mp3`/`.wav` tracks discovered in `mods\viper-vicefy\music\`.
    local_tracks: Vec<LocalTrack>,
    local_idx: usize,
    local_dir: String,
    mci_opened: bool,

    // Wardrobe headphone catalog (sorted hashes with `kind == 0xBCC9_A791`).
    headphone_hashes: Vec<u32>,
    headphone_equip_cursor: usize,
    equip_in_flight: bool,

    // Cached live context
    last_in_vehicle: bool,
    last_wearing_headphones: bool,
    last_live_station_hash: u32,
    hud_active: bool,
}

impl VicefyState {
    fn new() -> Self {
        Self {
            require_headphones: false,
            now_playing_hud: true,
            auto_pause_env: true,
            volume: 75,
            favorites: FavoriteList::default(),
            playback: PlaybackState::Stopped,
            source: SourceMode::Radio,
            catalog: StationCatalog::default(),
            locked_by_us: Vec::new(),
            local_tracks: Vec::new(),
            local_idx: 0,
            local_dir: String::new(),
            mci_opened: false,
            headphone_hashes: Vec::new(),
            headphone_equip_cursor: 0,
            equip_in_flight: false,
            last_in_vehicle: false,
            last_wearing_headphones: false,
            last_live_station_hash: 0,
            hud_active: false,
        }
    }

    fn load_store(&mut self, g: &Game<'_>) {
        let store = g.store();
        if let Some(v) = store.get_bool(KEY_REQ_HEADPHONES) {
            self.require_headphones = v;
        }
        if let Some(v) = store.get_bool(KEY_NOW_PLAYING_HUD) {
            self.now_playing_hud = v;
        }
        if let Some(v) = store.get_bool(KEY_AUTO_PAUSE_ENV) {
            self.auto_pause_env = v;
        }
        if let Some(v) = store.get_i64(KEY_VOLUME) {
            self.volume = v.clamp(0, 100) as u8;
        }
        if let Some(raw) = store.get(KEY_FAVORITES) {
            self.favorites = FavoriteList::parse(&raw);
        }
        if let Some(h) = store.get_i64(KEY_SELECTED_STATION) {
            if h > 0 {
                let _ = self.catalog.select_by_hash(h as u32);
            }
        }
    }

    fn save_store(&self, g: &Game<'_>) {
        let store = g.store();
        let _ = store.set(KEY_REQ_HEADPHONES, if self.require_headphones { "true" } else { "false" });
        let _ = store.set(KEY_NOW_PLAYING_HUD, if self.now_playing_hud { "true" } else { "false" });
        let _ = store.set(KEY_AUTO_PAUSE_ENV, if self.auto_pause_env { "true" } else { "false" });
        let _ = store.set(KEY_VOLUME, &format!("{}", self.volume));
        let _ = store.set(KEY_FAVORITES, &self.favorites.serialize());
        if let Some(st) = self.catalog.current() {
            let _ = store.set(KEY_SELECTED_STATION, &format!("{}", st.hash));
        }
    }

    fn refresh_stations(&mut self, g: &Game<'_>) {
        let preferred = self
            .catalog
            .current()
            .map(|s| s.hash)
            .or_else(|| g.store().get_i64(KEY_SELECTED_STATION).map(|v| v as u32));

        // Ensure any stations we temporarily locked are visible when refreshing the catalog.
        let mut hashes: Vec<u32> = audio::radio_stations(g)
            .into_iter()
            .map(|s| s.hash())
            .collect();
        for &h in &self.locked_by_us {
            if !hashes.contains(&h) {
                hashes.push(h);
            }
        }

        let entries: Vec<StationEntry> = hashes
            .into_iter()
            .map(|hash| {
                let name = resolve_station_name(g, hash);
                StationEntry { hash, name }
            })
            .collect();

        self.catalog.set_stations(entries, preferred);
    }

    fn rescan_local_music(&mut self) {
        if self.local_dir.is_empty() {
            if let Some(gd) = resolve_game_dir() {
                self.local_dir = join_path(&gd, LOCAL_MUSIC_REL);
            } else {
                self.local_dir = LOCAL_MUSIC_REL.to_string();
            }
        }
        ensure_dir_all(&self.local_dir);
        self.local_tracks = scan_audio_dir(&self.local_dir);
        if self.local_idx >= self.local_tracks.len() {
            self.local_idx = 0;
        }
        if !self.local_tracks.is_empty() && is_audio_available() {
            self.source = SourceMode::Local;
        }
    }

    fn is_wearing_headphones(&self, g: &Game<'_>) -> bool {
        if self.headphone_hashes.is_empty() {
            return false;
        }
        let Ok(me) = g.player() else { return false };
        let Ok(outfit) = Outfit::of(g, &me) else {
            return false;
        };
        let items = outfit.items(g);
        outfit.release(g);
        items
            .iter()
            .any(|it| self.headphone_hashes.binary_search(&it.hash).is_ok())
    }

    fn is_in_water(&self, g: &Game<'_>) -> bool {
        let Ok(me) = g.player() else { return false };
        let Ok(pos) = me.position() else { return false };
        match g.water_height(pos) {
            Ok(Some(wh)) if wh.is_finite() => pos.z <= wh + WATER_SURFACE_MARGIN_M,
            _ => false,
        }
    }

    fn current_gate(&mut self, g: &Game<'_>) -> PlaybackGate {
        let in_vehicle = g
            .player()
            .ok()
            .is_some_and(|me| me.vehicle().ok().flatten().is_some());
        let wearing_hp = self.is_wearing_headphones(g);
        let in_cutscene = g.cutscene_active();
        let in_water = self.is_in_water(g);
        self.last_in_vehicle = in_vehicle;
        self.last_wearing_headphones = wearing_hp;
        evaluate_playback_gate(
            self.require_headphones,
            self.auto_pause_env,
            in_vehicle,
            wearing_hp,
            in_cutscene,
            in_water,
        )
    }

    fn active_title(&self, g: &Game<'_>) -> String {
        match self.source {
            SourceMode::Local => self
                .local_tracks
                .get(self.local_idx)
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "No Local Tracks".to_string()),
            SourceMode::Radio => {
                if let Some(st) = self.catalog.current() {
                    st.name.clone()
                } else if let Some(live) = audio::player_radio_station(g) {
                    resolve_station_name(g, live.hash())
                } else {
                    "No Station Selected".to_string()
                }
            }
        }
    }

    fn show_hud(&mut self, g: &Game<'_>) {
        if !self.now_playing_hud {
            return;
        }
        let title = self.active_title(g);
        let msg = format_hud_banner(
            self.playback,
            &title,
            self.last_in_vehicle,
            self.last_wearing_headphones,
        );
        let _ = g.help_text(&msg, HUD_BANNER_MS);
        self.hud_active = true;
    }

    fn clear_hud(&mut self, g: &Game<'_>) {
        if self.hud_active {
            let _ = g.clear_help_text();
            self.hud_active = false;
        }
    }

    /// Restores any GTA VI radio stations temporarily locked by Vicefy's station focus.
    fn restore_locked_stations(&mut self, g: &Game<'_>) {
        if self.locked_by_us.is_empty() {
            return;
        }
        let to_restore = core::mem::take(&mut self.locked_by_us);
        for hash in to_restore {
            RadioStation(hash).set_locked(g, false);
        }
    }

    /// Focuses the GTA VI radio wheel onto `target_hash` by unlocking it and temporarily locking
    /// other non-OFF stations so car radio tunes directly to the chosen Vicefy station.
    fn focus_radio_station(&mut self, g: &Game<'_>, target_hash: u32) {
        self.restore_locked_stations(g);
        let off_hash = RadioStation::named("OFF").hash();
        RadioStation(target_hash).set_locked(g, false);
        for st in &self.catalog.stations {
            if st.hash != target_hash && st.hash != off_hash {
                RadioStation(st.hash).set_locked(g, true);
                self.locked_by_us.push(st.hash);
            }
        }
    }

    fn apply_playback_start(&mut self, g: &Game<'_>) {
        match self.source {
            SourceMode::Local => {
                if self.local_tracks.is_empty() {
                    self.source = SourceMode::Radio;
                    self.apply_playback_start(g);
                    return;
                }
                if self.mci_opened && mci_resume().is_ok() {
                    let _ = mci_set_volume(self.volume);
                } else if let Some(track) = self.local_tracks.get(self.local_idx) {
                    if mci_play(&track.path, self.volume).is_ok() {
                        self.mci_opened = true;
                    }
                }
            }
            SourceMode::Radio => {
                if self.catalog.stations.is_empty() {
                    self.refresh_stations(g);
                }
                if let Some(st) = self.catalog.current().cloned() {
                    self.focus_radio_station(g, st.hash);
                }
            }
        }
    }

    fn apply_playback_pause(&mut self, g: &Game<'_>) {
        if self.mci_opened {
            let _ = mci_pause();
        }
        self.restore_locked_stations(g);
    }

    fn toggle_play_pause(&mut self, g: &Game<'_>) {
        let gate = self.current_gate(g);
        let (next_state, ok) = transition_play_pause(self.playback, gate);
        self.playback = next_state;
        if !ok {
            beep(g, false);
            match gate {
                PlaybackGate::BlockedNoHeadphones => {
                    let _ = g.notify("Put on headphones/earbuds to listen to Vicefy!");
                }
                PlaybackGate::BlockedEnvironment => {
                    let _ = g.notify("Vicefy paused during cutscene / water");
                }
                PlaybackGate::Allowed => {}
            }
            self.show_hud(g);
            return;
        }
        beep(g, true);
        if self.playback.is_playing() {
            self.apply_playback_start(g);
        } else {
            self.apply_playback_pause(g);
        }
        self.show_hud(g);
    }

    fn next_track(&mut self, g: &Game<'_>) {
        let gate = self.current_gate(g);
        if !matches!(gate, PlaybackGate::Allowed) {
            beep(g, false);
            if matches!(gate, PlaybackGate::BlockedNoHeadphones) {
                let _ = g.notify("Put on headphones/earbuds to listen to Vicefy!");
            }
            self.playback = transition_on_gate_change(self.playback, gate);
            self.show_hud(g);
            return;
        }

        match self.source {
            SourceMode::Local if !self.local_tracks.is_empty() => {
                self.local_idx = (self.local_idx + 1) % self.local_tracks.len();
                self.playback = PlaybackState::Playing;
                if let Some(track) = self.local_tracks.get(self.local_idx) {
                    if mci_play(&track.path, self.volume).is_ok() {
                        self.mci_opened = true;
                    }
                }
                beep(g, true);
                self.show_hud(g);
            }
            _ => {
                self.source = SourceMode::Radio;
                if self.catalog.stations.is_empty() {
                    self.refresh_stations(g);
                }
                if let Some(next_st) = self.catalog.next_station().cloned() {
                    self.playback = PlaybackState::Playing;
                    self.focus_radio_station(g, next_st.hash);
                    self.save_store(g);
                    beep(g, true);
                    self.show_hud(g);
                } else {
                    beep(g, false);
                    let _ = g.notify("Vicefy: No radio stations available");
                }
            }
        }
    }

    fn play_station(&mut self, g: &Game<'_>, hash: u32) {
        let gate = self.current_gate(g);
        if !matches!(gate, PlaybackGate::Allowed) {
            beep(g, false);
            if matches!(gate, PlaybackGate::BlockedNoHeadphones) {
                let _ = g.notify("Put on headphones/earbuds to listen to Vicefy!");
            }
            return;
        }
        if self.mci_opened {
            mci_stop_and_close();
            self.mci_opened = false;
        }
        self.source = SourceMode::Radio;
        if self.catalog.select_by_hash(hash).is_some() {
            self.playback = PlaybackState::Playing;
            self.focus_radio_station(g, hash);
            self.save_store(g);
            beep(g, true);
            self.show_hud(g);
        }
    }

    fn play_local_index(&mut self, g: &Game<'_>, idx: usize) {
        let gate = self.current_gate(g);
        if !matches!(gate, PlaybackGate::Allowed) {
            beep(g, false);
            if matches!(gate, PlaybackGate::BlockedNoHeadphones) {
                let _ = g.notify("Put on headphones/earbuds to listen to Vicefy!");
            }
            return;
        }
        if idx >= self.local_tracks.len() {
            return;
        }
        self.restore_locked_stations(g);
        self.source = SourceMode::Local;
        self.local_idx = idx;
        self.playback = PlaybackState::Playing;
        let path = self.local_tracks[idx].path.clone();
        if mci_play(&path, self.volume).is_ok() {
            self.mci_opened = true;
            beep(g, true);
            self.show_hud(g);
        } else {
            beep(g, false);
            let _ = g.notify("Vicefy: Could not play audio file");
        }
    }

    fn tick(&mut self, g: &Game<'_>) {
        let prev_in_veh = self.last_in_vehicle;
        let gate = self.current_gate(g);
        let prev_state = self.playback;
        let next_state = transition_on_gate_change(prev_state, gate);

        if next_state != prev_state {
            self.playback = next_state;
            if next_state.is_playing() {
                self.apply_playback_start(g);
            } else {
                self.apply_playback_pause(g);
            }
            self.show_hud(g);
        }

        // Auto-advance local audio track when the current track ends.
        if self.source == SourceMode::Local
            && self.playback.is_playing()
            && self.mci_opened
            && !self.local_tracks.is_empty()
            && !mci_is_playing()
        {
            self.local_idx = (self.local_idx + 1) % self.local_tracks.len();
            let path = self.local_tracks[self.local_idx].path.clone();
            if mci_play(&path, self.volume).is_ok() {
                self.show_hud(g);
            }
        }

        // Track live car radio station changes so Vicefy HUD reflects car radio tuning too.
        if self.last_in_vehicle {
            let live_hash = audio::player_radio_station(g).map_or(0, |s| s.hash());
            if live_hash != self.last_live_station_hash {
                self.last_live_station_hash = live_hash;
                let off_hash = RadioStation::named("OFF").hash();
                if live_hash != 0 && live_hash != off_hash && self.source == SourceMode::Radio {
                    let _ = self.catalog.select_by_hash(live_hash);
                    if self.now_playing_hud && (self.playback.is_playing() || !prev_in_veh) {
                        let name = resolve_station_name(g, live_hash);
                        let msg = format!("Vicefy | Car Stereo: {name}");
                        let _ = g.help_text(&msg, HUD_BANNER_MS);
                        self.hud_active = true;
                    }
                }
            }
        } else {
            self.last_live_station_hash = 0;
        }
    }

    fn shutdown(&mut self, g: &Game<'_>) {
        if self.mci_opened {
            mci_stop_and_close();
            self.mci_opened = false;
        }
        self.restore_locked_stations(g);
        self.clear_hud(g);
        self.playback = PlaybackState::Stopped;
    }
}

fn resolve_station_name(g: &Game<'_>, hash: u32) -> String {
    if hash == RadioStation::named("OFF").hash() {
        return "Radio OFF".to_string();
    }
    if let Some(label) = g.text(hash) {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    format!("Station 0x{hash:08X}")
}

fn beep(g: &Game<'_>, ok: bool) {
    let _ = audio::play_frontend(g, MENU_SOUNDS, if ok { SOUND_OK } else { SOUND_NO });
}

fn toggle_equip_headphones(shared: &Rc<RefCell<VicefyState>>, g: &Game<'_>) -> Result<()> {
    let me = g.player()?;
    let mut st = shared.borrow_mut();
    if st.headphone_hashes.is_empty() {
        beep(g, false);
        let _ = g.notify("Vicefy: No headphone items found in wardrobe catalog");
        return Ok(());
    }
    if st.equip_in_flight {
        let _ = g.notify("Vicefy: Equipping headphones...");
        return Ok(());
    }

    let outfit = Outfit::of(g, &me)?;
    let items = outfit.items(g);
    let worn: Vec<u32> = items
        .iter()
        .filter(|it| st.headphone_hashes.binary_search(&it.hash).is_ok())
        .map(|it| it.hash)
        .collect();

    if !worn.is_empty() {
        outfit.release(g);
        for h in worn {
            let _ = me.take_off(h);
        }
        st.last_wearing_headphones = false;
        beep(g, true);
        let _ = g.notify("Vicefy: Took off headphones");
        return Ok(());
    }

    // Try equipping the next available headphone piece from the catalog.
    let total = st.headphone_hashes.len();
    let mut added = false;
    for attempt in 0..total.min(16) {
        let idx = (st.headphone_equip_cursor + attempt) % total;
        let hash = st.headphone_hashes[idx];
        if outfit.add(g, Item { hash, variant: 0 }).is_ok() {
            st.headphone_equip_cursor = (idx + 1) % total;
            added = true;
            break;
        }
    }

    if !added {
        outfit.release(g);
        beep(g, false);
        let _ = g.notify("Vicefy: No compatible headphones for this character model");
        return Ok(());
    }

    st.equip_in_flight = true;
    drop(st);

    let s_done = shared.clone();
    if let Err(e) = outfit.apply(g, &me, move |g, res| {
        outfit.release(g);
        let mut st = s_done.borrow_mut();
        st.equip_in_flight = false;
        match res {
            Ok(()) => {
                st.last_wearing_headphones = true;
                beep(g, true);
                let _ = g.notify("Vicefy: Headphones equipped!");
                st.tick(g);
            }
            Err(_) => {
                beep(g, false);
                let _ = g.notify("Vicefy: Could not equip headphones on this model");
            }
        }
        Ok(())
    }) {
        outfit.release(g);
        shared.borrow_mut().equip_in_flight = false;
        beep(g, false);
        return Err(e);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Registration & Lifecycle
// ---------------------------------------------------------------------------

fn register(m: &mut Mod) {
    m.author("VIper Community")
        .description("Vicefy — In-game phone music streaming app (Spotify/Apple Music satire) with GTA VI radio catalog, local MP3/WAV on-foot playback, favorites, Now Playing HUD, and optional Require Headphones mode.");

    let shared = Rc::new(RefCell::new(VicefyState::new()));

    // Standardized Mod Menu (auto-assigned free F5-F12 in VIper Launcher -> Key Bindings).
    m.mod_menu(VicefyMenu {
        shared: shared.clone(),
    });

    // Hotkeys (auto-seeded into mods/viper_vicefy.toml under [keys]).
    {
        let s = shared.clone();
        m.action("vicefy_play_pause", Chord::new(Key::P).alt(), move |g| {
            s.borrow_mut().toggle_play_pause(g);
            Ok(())
        });
    }
    {
        let s = shared.clone();
        m.action("vicefy_next_track", Chord::new(Key::N).alt(), move |g| {
            s.borrow_mut().next_track(g);
            Ok(())
        });
    }

    // React immediately on entering/leaving vehicles.
    {
        let s = shared.clone();
        m.on_game_event(move |g, ev| {
            if matches!(
                ev,
                GameEvent::EnteredVehicle { .. } | GameEvent::LeftVehicle { .. }
            ) {
                s.borrow_mut().tick(g);
            }
            Ok(())
        });
    }

    // Initialize on world entry.
    {
        let s = shared.clone();
        m.on_start(move |g| {
            #[cfg(not(test))]
            ensure_launcher_keybindings_seeded();

            {
                let mut st = s.borrow_mut();
                st.headphone_hashes = load_headphone_hashes();
                st.refresh_stations(g);
                st.rescan_local_music();
                st.load_store(g);
                viper::log!(
                    "vicefy v{MOD_VERSION}: started (stations={}, local_tracks={}, hp_items={}, req_hp={}, hud={}, auto_pause={})",
                    st.catalog.stations.len(),
                    st.local_tracks.len(),
                    st.headphone_hashes.len(),
                    st.require_headphones,
                    st.now_playing_hud,
                    st.auto_pause_env,
                );
            }

            let s_tick = s.clone();
            g.every(POLL_INTERVAL_MS, move |g| {
                s_tick.borrow_mut().tick(g);
                Ok(Flow::Continue)
            });
            Ok(())
        });
    }

    // Cleanly stop audio, restore radio stations, and clear HUD on hot-reload / unload.
    {
        let s = shared.clone();
        m.on_unload(move |g| {
            s.borrow_mut().shutdown(g);
            viper::log!("vicefy v{MOD_VERSION}: unloaded cleanly");
            Ok(())
        });
    }
}

// ---------------------------------------------------------------------------
// Standardized Mod Menu (`Vicefy v0.1.0`)
// ---------------------------------------------------------------------------

struct VicefyMenu {
    shared: Rc<RefCell<VicefyState>>,
}

impl VicefyMenu {
    fn main_page(&self, g: &Game<'_>) -> Page {
        let st = self.shared.borrow();
        let title = st.active_title(g);
        let status_label = if st.playback.is_playing() {
            format!("Now Playing: {title}")
        } else {
            format!("Paused: {title}")
        };
        let status_detail = match st.playback {
            PlaybackState::Playing => {
                if st.last_in_vehicle {
                    "PLAYING [CAR]"
                } else if st.last_wearing_headphones {
                    "PLAYING [HP]"
                } else {
                    "PLAYING"
                }
            }
            PlaybackState::Paused(PauseReason::NoHeadphones) => "NEED HP",
            PlaybackState::Paused(PauseReason::Environment) => "AUTO-PAUSED",
            PlaybackState::Paused(PauseReason::Manual) | PlaybackState::Stopped => "PAUSED",
        };
        let hp_detail = if st.last_wearing_headphones {
            "Wearing"
        } else if st.headphone_hashes.is_empty() {
            "N/A"
        } else {
            "Off"
        };

        Page::new(
            PAGE_MAIN,
            format!("Vicefy v{MOD_VERSION}"),
            vec![
                Row::action(status_label)
                    .detail(status_detail)
                    .description("Vicefy live playback status. Select to refresh Now Playing HUD."),
                Row::action("Play / Pause Vicefy")
                    .detail(DEFAULT_KEY_PLAY_PAUSE)
                    .description("Toggle Vicefy music / radio playback."),
                Row::action("Next Track (Skip)")
                    .detail(DEFAULT_KEY_NEXT_TRACK)
                    .description("Skip to the next track or GTA VI radio station."),
                Row::submenu("Browse Radio Stations")
                    .detail(format!("{}", st.catalog.stations.len()))
                    .description("Browse all verified GTA VI radio stations and favorite them."),
                Row::submenu("Favorites")
                    .detail(format!("{}", st.favorites.hashes.len()))
                    .description("Quick-tune your saved favorite Vicefy stations."),
                Row::submenu("Local Music Library")
                    .detail(format!("{} tracks", st.local_tracks.len()))
                    .description("Play local .mp3/.wav files from mods\\viper-vicefy\\music\\ on foot or in vehicles."),
                Row::action("Equip / Toggle Headphones")
                    .detail(hp_detail)
                    .description("Quickly put on or take off GTA VI headphones for Headphones Mode."),
                Row::toggle("Require Headphones / AirPods", st.require_headphones)
                    .description("When On, on-foot playback requires wearing headphones (car stereo always works)."),
                Row::toggle("Now Playing HUD", st.now_playing_hud)
                    .description("Show Vicefy's phone-app style Now Playing banner when switching tracks."),
                Row::toggle("Auto-Pause in Cutscenes / Water", st.auto_pause_env)
                    .description("Automatically pause Vicefy during cutscenes or when swimming in water."),
            ],
        )
    }

    fn stations_page(&self, g: &Game<'_>) -> Page {
        let mut st = self.shared.borrow_mut();
        st.refresh_stations(g);
        let current_hash = st.catalog.current().map(|s| s.hash);
        let cur_fav = current_hash.is_some_and(|h| st.favorites.contains(h));

        let mut rows = Vec::with_capacity(st.catalog.stations.len() + 2);
        rows.push(
            Row::action(if cur_fav {
                "Unfavorite Current Station"
            } else {
                "Favorite Current Station"
            })
            .detail(if cur_fav { "★" } else { "☆" })
            .description("Add or remove the active station from Vicefy Favorites."),
        );
        rows.push(
            Row::action("Restore All Radio Stations")
                .detail(format!("{} locked", st.locked_by_us.len()))
                .description("Unlock every station temporarily focused by Vicefy."),
        );
        for s in &st.catalog.stations {
            let is_cur = current_hash == Some(s.hash);
            let is_fav = st.favorites.contains(s.hash);
            let detail = match (is_cur, is_fav) {
                (true, true) => "★ playing",
                (true, false) => "playing",
                (false, true) => "★",
                (false, false) => "",
            };
            rows.push(
                Row::action(s.name.clone())
                    .detail(detail)
                    .description("Tune Vicefy to this GTA VI radio station."),
            );
        }
        Page::new(PAGE_STATIONS, "Vicefy — Radio Stations", rows)
    }

    fn favorites_page(&self, g: &Game<'_>) -> Page {
        let st = self.shared.borrow();
        let current_hash = st.catalog.current().map(|s| s.hash);
        let mut rows = Vec::new();
        if st.favorites.hashes.is_empty() {
            rows.push(
                Row::action("No favorite stations yet")
                    .description("Open Browse Radio Stations and select Favorite Current Station."),
            );
        } else {
            for &h in &st.favorites.hashes {
                let name = st
                    .catalog
                    .stations
                    .iter()
                    .find(|s| s.hash == h)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| resolve_station_name(g, h));
                rows.push(
                    Row::action(name)
                        .detail(if current_hash == Some(h) { "playing" } else { "★" })
                        .description("Tune Vicefy to this favorite station."),
                );
            }
            rows.push(
                Row::action("Clear All Favorites")
                    .description("Remove all saved stations from Vicefy Favorites."),
            );
        }
        Page::new(PAGE_FAVORITES, "Vicefy — Favorites", rows)
    }

    fn local_page(&self) -> Page {
        let st = self.shared.borrow();
        let mut rows = Vec::new();
        rows.push(
            Row::action("Rescan Music Folder")
                .detail(format!("{} found", st.local_tracks.len()))
                .description("Scan mods\\viper-vicefy\\music\\ for .mp3 and .wav files."),
        );
        rows.push(
            Row::action("Local Playback Volume")
                .detail(format!("{}%", st.volume))
                .description("Cycle volume for local MP3/WAV tracks."),
        );
        if st.local_tracks.is_empty() {
            rows.push(
                Row::action("Drop .mp3 / .wav in mods\\viper-vicefy\\music\\")
                    .description("Add local tracks to stream custom music on foot and in vehicles."),
            );
        } else {
            for (i, t) in st.local_tracks.iter().enumerate() {
                let is_cur = st.source == SourceMode::Local
                    && st.local_idx == i
                    && st.playback.is_playing();
                rows.push(
                    Row::action(t.title.clone())
                        .detail(if is_cur { "playing" } else { "" })
                        .description("Play this local track on Vicefy."),
                );
            }
        }
        Page::new(PAGE_LOCAL, "Vicefy — Local Library", rows)
    }
}

fn refresh_rows(menu: &mut Menu, page: Page) {
    if let Some(cur) = menu.page_mut() {
        cur.set_rows(page.rows);
    }
}

impl MenuHandler for VicefyMenu {
    fn open(&mut self, g: &Game<'_>) -> Result<Page> {
        {
            let mut st = self.shared.borrow_mut();
            let _ = st.current_gate(g);
            if st.catalog.stations.is_empty() {
                st.refresh_stations(g);
            }
        }
        Ok(self.main_page(g))
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        match event {
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_STATUS,
            } => {
                {
                    let mut st = self.shared.borrow_mut();
                    let _ = st.current_gate(g);
                    st.show_hud(g);
                }
                beep(g, true);
                refresh_rows(menu, self.main_page(g));
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_PLAY_PAUSE,
            } => {
                self.shared.borrow_mut().toggle_play_pause(g);
                refresh_rows(menu, self.main_page(g));
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_NEXT,
            } => {
                self.shared.borrow_mut().next_track(g);
                refresh_rows(menu, self.main_page(g));
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_STATIONS,
            } => {
                menu.push(self.stations_page(g));
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_FAVORITES,
            } => {
                menu.push(self.favorites_page(g));
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_LOCAL,
            } => {
                menu.push(self.local_page());
            }
            Event::Selected {
                page: PAGE_MAIN,
                row: ROW_EQUIP_HP,
            } => {
                let _ = toggle_equip_headphones(&self.shared, g);
                refresh_rows(menu, self.main_page(g));
            }
            Event::Toggled {
                page: PAGE_MAIN,
                row: ROW_REQ_HP,
                on,
            } => {
                {
                    let mut st = self.shared.borrow_mut();
                    st.require_headphones = on;
                    st.save_store(g);
                    st.tick(g);
                }
                beep(g, true);
                let _ = g.notify(if on {
                    "Vicefy: Headphones / AirPods required on foot"
                } else {
                    "Vicefy: Headphones requirement Off"
                });
                refresh_rows(menu, self.main_page(g));
            }
            Event::Toggled {
                page: PAGE_MAIN,
                row: ROW_HUD,
                on,
            } => {
                {
                    let mut st = self.shared.borrow_mut();
                    st.now_playing_hud = on;
                    if !on {
                        st.clear_hud(g);
                    } else {
                        st.show_hud(g);
                    }
                    st.save_store(g);
                }
                beep(g, true);
                refresh_rows(menu, self.main_page(g));
            }
            Event::Toggled {
                page: PAGE_MAIN,
                row: ROW_AUTO_PAUSE,
                on,
            } => {
                {
                    let mut st = self.shared.borrow_mut();
                    st.auto_pause_env = on;
                    st.save_store(g);
                    st.tick(g);
                }
                beep(g, true);
                refresh_rows(menu, self.main_page(g));
            }

            // --- Radio Stations Submenu ---
            Event::Selected {
                page: PAGE_STATIONS,
                row: 0,
            } => {
                {
                    let mut st = self.shared.borrow_mut();
                    if let Some(cur) = st.catalog.current().cloned() {
                        let added = st.favorites.toggle(cur.hash);
                        st.save_store(g);
                        beep(g, true);
                        let _ = g.notify(&format!(
                            "Vicefy: {} {}",
                            if added { "Favorited" } else { "Removed" },
                            cur.name
                        ));
                    } else {
                        beep(g, false);
                    }
                }
                refresh_rows(menu, self.stations_page(g));
            }
            Event::Selected {
                page: PAGE_STATIONS,
                row: 1,
            } => {
                {
                    let mut st = self.shared.borrow_mut();
                    st.restore_locked_stations(g);
                }
                beep(g, true);
                let _ = g.notify("Vicefy: Restored all radio stations");
                refresh_rows(menu, self.stations_page(g));
            }
            Event::Selected {
                page: PAGE_STATIONS,
                row,
            } if row >= 2 => {
                let hash = self
                    .shared
                    .borrow()
                    .catalog
                    .stations
                    .get(row - 2)
                    .map(|s| s.hash);
                if let Some(h) = hash {
                    self.shared.borrow_mut().play_station(g, h);
                    refresh_rows(menu, self.stations_page(g));
                }
            }

            // --- Favorites Submenu ---
            Event::Selected {
                page: PAGE_FAVORITES,
                row,
            } => {
                let (fav_len, chosen) = {
                    let st = self.shared.borrow();
                    (st.favorites.hashes.len(), st.favorites.hashes.get(row).copied())
                };
                if fav_len == 0 {
                    beep(g, false);
                } else if row == fav_len {
                    {
                        let mut st = self.shared.borrow_mut();
                        st.favorites.hashes.clear();
                        st.save_store(g);
                    }
                    beep(g, true);
                    let _ = g.notify("Vicefy: Cleared favorites");
                    refresh_rows(menu, self.favorites_page(g));
                } else if let Some(h) = chosen {
                    self.shared.borrow_mut().play_station(g, h);
                    refresh_rows(menu, self.favorites_page(g));
                }
            }

            // --- Local Library Submenu ---
            Event::Selected {
                page: PAGE_LOCAL,
                row: 0,
            } => {
                let count = {
                    let mut st = self.shared.borrow_mut();
                    st.rescan_local_music();
                    st.local_tracks.len()
                };
                beep(g, true);
                let _ = g.notify(&format!("Vicefy: Found {count} local track(s)"));
                refresh_rows(menu, self.local_page());
            }
            Event::Selected {
                page: PAGE_LOCAL,
                row: 1,
            } => {
                let vol = {
                    let mut st = self.shared.borrow_mut();
                    let next = VOLUME_STEPS
                        .iter()
                        .copied()
                        .find(|&v| v > st.volume)
                        .unwrap_or(VOLUME_STEPS[0]);
                    st.volume = next;
                    if st.mci_opened {
                        let _ = mci_set_volume(next);
                    }
                    st.save_store(g);
                    next
                };
                beep(g, true);
                let _ = g.notify(&format!("Vicefy Volume: {vol}%"));
                refresh_rows(menu, self.local_page());
            }
            Event::Selected {
                page: PAGE_LOCAL,
                row,
            } if row >= 2 => {
                let has_tracks = !self.shared.borrow().local_tracks.is_empty();
                if has_tracks {
                    self.shared.borrow_mut().play_local_index(g, row - 2);
                    refresh_rows(menu, self.local_page());
                } else {
                    beep(g, false);
                }
            }

            _ => {}
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Host Unit Tests (`cargo test --lib --target aarch64-apple-darwin`)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use audio_backend::{
        is_supported_audio_file, join_path, strip_extension, strip_viper_rt_dir,
    };

    fn sample_stations() -> Vec<StationEntry> {
        vec![
            StationEntry {
                hash: RadioStation::named("OFF").hash(),
                name: "Radio OFF".to_string(),
            },
            StationEntry {
                hash: 0x1111_0001,
                name: "Vice City FM".to_string(),
            },
            StationEntry {
                hash: 0x2222_0002,
                name: "Leonida Beats".to_string(),
            },
            StationEntry {
                hash: 0x3333_0003,
                name: "Ocean Drive Synth".to_string(),
            },
        ]
    }

    #[test]
    fn station_catalog_cycles_and_skips_off() {
        let mut cat = StationCatalog::default();
        assert!(cat.current().is_none());
        assert!(cat.next_station().is_none());

        cat.set_stations(sample_stations(), None);
        // Should default to first non-OFF station.
        assert_eq!(cat.current().unwrap().hash, 0x1111_0001);

        assert_eq!(cat.next_station().unwrap().hash, 0x2222_0002);
        assert_eq!(cat.next_station().unwrap().hash, 0x3333_0003);
        // Wraps around and skips OFF.
        assert_eq!(cat.next_station().unwrap().hash, 0x1111_0001);

        // Selecting by hash works and is preserved on refresh.
        assert_eq!(cat.select_by_hash(0x2222_0002).unwrap().name, "Leonida Beats");
        cat.set_stations(sample_stations(), None);
        assert_eq!(cat.current().unwrap().hash, 0x2222_0002);
    }

    #[test]
    fn favorites_add_remove_dedup_and_roundtrip() {
        let mut favs = FavoriteList::default();
        assert!(!favs.add(0));
        assert!(favs.add(0x1111_0001));
        assert!(!favs.add(0x1111_0001)); // dedup
        assert!(favs.add(0x2222_0002));
        assert_eq!(favs.hashes.len(), 2);

        let raw = favs.serialize();
        assert_eq!(raw, "11110001,22220002");

        let parsed = FavoriteList::parse("0x11110001, 22220002, 11110001, nothex, 0");
        assert_eq!(parsed, favs);

        assert!(!favs.toggle(0x1111_0001)); // removed
        assert!(!favs.contains(0x1111_0001));
        assert!(favs.toggle(0x1111_0001)); // re-added
        assert!(favs.remove(0x2222_0002));
        assert!(!favs.remove(0x2222_0002));
    }

    #[test]
    fn headphone_gating_on_foot_vs_vehicle() {
        // Requirement OFF -> always allowed on foot without headphones.
        assert_eq!(
            evaluate_playback_gate(false, true, false, false, false, false),
            PlaybackGate::Allowed
        );
        // Requirement ON, on foot, no headphones -> blocked.
        assert_eq!(
            evaluate_playback_gate(true, true, false, false, false, false),
            PlaybackGate::BlockedNoHeadphones
        );
        // Requirement ON, on foot, wearing headphones -> allowed.
        assert_eq!(
            evaluate_playback_gate(true, true, false, true, false, false),
            PlaybackGate::Allowed
        );
        // Requirement ON, in vehicle, no headphones -> allowed (car stereo!).
        assert_eq!(
            evaluate_playback_gate(true, true, true, false, false, false),
            PlaybackGate::Allowed
        );
        // Auto-pause in cutscene / water overrides even when wearing headphones.
        assert_eq!(
            evaluate_playback_gate(true, true, false, true, true, false),
            PlaybackGate::BlockedEnvironment
        );
        assert_eq!(
            evaluate_playback_gate(false, true, false, false, false, true),
            PlaybackGate::BlockedEnvironment
        );
        // Auto-pause disabled -> allowed in cutscene / water.
        assert_eq!(
            evaluate_playback_gate(false, false, false, false, true, true),
            PlaybackGate::Allowed
        );
    }

    #[test]
    fn play_pause_and_auto_resume_transitions() {
        // Start playing when allowed.
        let (st, ok) = transition_play_pause(PlaybackState::Stopped, PlaybackGate::Allowed);
        assert!(ok);
        assert_eq!(st, PlaybackState::Playing);

        // Entering cutscene auto-pauses.
        let st = transition_on_gate_change(st, PlaybackGate::BlockedEnvironment);
        assert_eq!(st, PlaybackState::Paused(PauseReason::Environment));
        assert!(st.is_auto_paused());

        // Leaving cutscene auto-resumes.
        let st = transition_on_gate_change(st, PlaybackGate::Allowed);
        assert_eq!(st, PlaybackState::Playing);

        // Taking off headphones auto-pauses; putting them back on auto-resumes.
        let st = transition_on_gate_change(st, PlaybackGate::BlockedNoHeadphones);
        assert_eq!(st, PlaybackState::Paused(PauseReason::NoHeadphones));
        let st = transition_on_gate_change(st, PlaybackGate::Allowed);
        assert_eq!(st, PlaybackState::Playing);

        // Manual pause must NOT auto-resume when gate becomes Allowed.
        let (st, ok) = transition_play_pause(st, PlaybackGate::Allowed);
        assert!(ok);
        assert_eq!(st, PlaybackState::Paused(PauseReason::Manual));
        assert_eq!(
            transition_on_gate_change(st, PlaybackGate::Allowed),
            PlaybackState::Paused(PauseReason::Manual)
        );

        // Trying to play without headphones stays blocked.
        let (st, ok) =
            transition_play_pause(PlaybackState::Stopped, PlaybackGate::BlockedNoHeadphones);
        assert!(!ok);
        assert_eq!(st, PlaybackState::Paused(PauseReason::NoHeadphones));
    }

    #[test]
    fn toml_keybind_seeding_preserves_user_binds() {
        let seeded = seed_missing_keybindings_toml("").expect("fresh toml should seed");
        let (cfg, _) = Config::parse(&seeded);
        assert_eq!(cfg.get("keys.vicefy_play_pause"), Some(DEFAULT_KEY_PLAY_PAUSE));
        assert_eq!(cfg.get("keys.vicefy_next_track"), Some(DEFAULT_KEY_NEXT_TRACK));

        // Idempotent on second pass.
        assert!(seed_missing_keybindings_toml(&seeded).is_none());

        // Never overwrites user-customized bind or unrelated [mod] settings.
        let custom = "[keys]\nmenu = \"F8\"\nvicefy_play_pause = \"Ctrl+P\"\n\n[mod]\nfoo = \"bar\"\n";
        let updated = seed_missing_keybindings_toml(custom).expect("should add missing next_track");
        let (cfg2, _) = Config::parse(&updated);
        assert_eq!(cfg2.get("keys.menu"), Some("F8"));
        assert_eq!(cfg2.get("keys.vicefy_play_pause"), Some("Ctrl+P"));
        assert_eq!(cfg2.get("keys.vicefy_next_track"), Some(DEFAULT_KEY_NEXT_TRACK));
        assert_eq!(cfg2.get("mod.foo"), Some("bar"));
    }

    #[test]
    fn hud_banner_and_audio_path_helpers() {
        assert_eq!(
            format_hud_banner(PlaybackState::Playing, "Vice City FM", false, true),
            "Vicefy | Playing: Vice City FM [Headphones]"
        );
        assert_eq!(
            format_hud_banner(PlaybackState::Playing, "Vice City FM", true, false),
            "Vicefy | Playing: Vice City FM [Car Stereo]"
        );
        assert!(format_hud_banner(
            PlaybackState::Paused(PauseReason::NoHeadphones),
            "Vice City FM",
            false,
            false
        )
        .contains("headphones/earbuds"));

        assert!(is_supported_audio_file("song.mp3"));
        assert!(is_supported_audio_file("SONG.WAV"));
        assert!(!is_supported_audio_file("notes.txt"));
        assert!(!is_supported_audio_file("bad\"name.mp3"));
        assert_eq!(strip_extension("Vice_Nights.mp3"), "Vice_Nights");
        assert_eq!(
            strip_viper_rt_dir(r"D:\GTA6\.viper-rt-abcd1234"),
            r"D:\GTA6"
        );
        assert_eq!(
            join_path(r"D:\GTA6", r"mods\viper-vicefy\music"),
            r"D:\GTA6\mods\viper-vicefy\music"
        );
    }
}
