//! The phone music player & multi-station custom radio deck:
//! - GTA VI built-in radio stations (browse, favorite, focus the radio wheel, headphones on foot)
//! - Custom Radio Stations (`mods\viper-vicefy\stations\<Station Name>\` and legacy subfolders in
//!   `mods\viper-vicefy\music\`) supporting MP3, WAV, FLAC, OGG, M4A, `.m3u`/`.m3u8`/`.pls`
//!   playlists, and `stream.txt` live HTTP/HTTPS streams
//! - Live continuous broadcast clocks & true Fisher-Yates shuffle-without-repeats
//! - Spatial 3D car stereo with walk-away distance fade (`0..25 m`), equal-power camera stereo
//!   panning, and door/window low-pass muffling

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viper::appearance::{Item, Outfit};
use viper::audio::{self, RadioStation};
use viper::Game;

use crate::files::{self, Track};
use crate::player;
#[cfg(test)]
use crate::spatial::SpatialDsp;
use crate::spatial::VehicleRadioTracker;
use crate::stations::{self, CustomStation};

/// The local music folder, relative to the game folder.
pub const LOCAL_MUSIC_REL: &str = "mods\\viper-vicefy\\music";

/// HUD frontend sound set and cues (GTA VI 1.0.2.1).
const MENU_SOUNDS: u32 = 0xC39B_8368;
const SOUND_OK: u32 = 0x2290_93E8;
const SOUND_NO: u32 = 0x9437_2832;

pub const POLL_INTERVAL_MS: u64 = 450;
/// Fast spatial DSP refresh interval (~16 Hz) for smooth panning & door muffling.
pub const SPATIAL_INTERVAL_MS: u64 = 60;
const HUD_BANNER_MS: u32 = 4200;
/// How far above the water surface still counts as "in water" (m).
const WATER_SURFACE_MARGIN_M: f32 = 0.35;
const MAX_FAVORITES: usize = 32;
pub const VOLUME_STEPS: &[u8] = &[20, 40, 60, 75, 90, 100];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StationEntry {
    pub hash: u32,
    pub name: String,
}

/// Why playback is paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseReason {
    /// The player paused (or never started).
    Manual,
    /// On foot without headphones while "Require headphones" is on.
    NoHeadphones,
    /// In a cutscene or in water.
    Environment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Playing,
    Paused(PauseReason),
}

impl PlaybackState {
    pub fn is_playing(self) -> bool {
        matches!(self, Self::Playing)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackGate {
    Allowed,
    BlockedNoHeadphones,
    BlockedEnvironment,
}

/// In a vehicle headphones are never required (car stereo); cutscenes and water pause playback
/// when auto-pause is on.
pub fn evaluate_playback_gate(
    require_headphones: bool,
    auto_pause_env: bool,
    in_vehicle: bool,
    wearing_headphones: bool,
    in_cutscene: bool,
    in_water: bool,
) -> PlaybackGate {
    if auto_pause_env && (in_cutscene || in_water) {
        PlaybackGate::BlockedEnvironment
    } else if require_headphones && !in_vehicle && !wearing_headphones {
        PlaybackGate::BlockedNoHeadphones
    } else {
        PlaybackGate::Allowed
    }
}

/// The Play / Pause key. Returns the new state and whether the request went through.
pub fn transition_play_pause(current: PlaybackState, gate: PlaybackGate) -> (PlaybackState, bool) {
    match (current, gate) {
        (PlaybackState::Playing, _) => (PlaybackState::Paused(PauseReason::Manual), true),
        (_, PlaybackGate::Allowed) => (PlaybackState::Playing, true),
        (_, PlaybackGate::BlockedNoHeadphones) => (PlaybackState::Paused(PauseReason::NoHeadphones), false),
        (_, PlaybackGate::BlockedEnvironment) => (PlaybackState::Paused(PauseReason::Environment), false),
    }
}

/// Automatic pause and resume. A manual pause is never resumed automatically.
pub fn transition_on_gate_change(current: PlaybackState, gate: PlaybackGate) -> PlaybackState {
    use PauseReason::*;
    use PlaybackState::*;
    match (current, gate) {
        (Playing, PlaybackGate::BlockedNoHeadphones) => Paused(NoHeadphones),
        (Playing, PlaybackGate::BlockedEnvironment) => Paused(Environment),
        (Paused(NoHeadphones | Environment), PlaybackGate::Allowed) => Playing,
        (Paused(NoHeadphones), PlaybackGate::BlockedEnvironment) => Paused(Environment),
        (Paused(Environment), PlaybackGate::BlockedNoHeadphones) => Paused(NoHeadphones),
        _ => current,
    }
}

/// The GTA VI built-in radio stations, cycled with wrap-around (skipping `OFF`).
#[derive(Clone, Debug, Default)]
pub struct StationCatalog {
    pub stations: Vec<StationEntry>,
    selected: Option<usize>,
}

impl StationCatalog {
    pub fn set_stations(&mut self, stations: Vec<StationEntry>, preferred: Option<u32>) {
        let keep = preferred.or_else(|| self.current().map(|s| s.hash));
        self.stations = stations;
        let off = RadioStation::named("OFF").hash();
        self.selected = if self.stations.is_empty() {
            None
        } else {
            keep.and_then(|h| self.stations.iter().position(|s| s.hash == h))
                .or_else(|| self.stations.iter().position(|s| s.hash != off))
                .or(Some(0))
        };
    }

    pub fn current(&self) -> Option<&StationEntry> {
        self.selected.and_then(|i| self.stations.get(i))
    }

    pub fn select_by_hash(&mut self, hash: u32) -> Option<&StationEntry> {
        let pos = self.stations.iter().position(|s| s.hash == hash)?;
        self.selected = Some(pos);
        self.stations.get(pos)
    }

    pub fn next_station(&mut self) -> Option<&StationEntry> {
        let len = self.stations.len();
        if len == 0 {
            return None;
        }
        let off = RadioStation::named("OFF").hash();
        let start = self.selected.map_or(0, |i| (i + 1) % len);
        let idx = (0..len)
            .map(|o| (start + o) % len)
            .find(|&i| self.stations[i].hash != off || len == 1)
            .unwrap_or(start);
        self.selected = Some(idx);
        self.stations.get(idx)
    }
}

/// Favorite station hashes: unique, non-zero, at most [`MAX_FAVORITES`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FavoriteList {
    pub hashes: Vec<u32>,
}

impl FavoriteList {
    pub fn contains(&self, hash: u32) -> bool {
        self.hashes.contains(&hash)
    }

    pub fn add(&mut self, hash: u32) -> bool {
        if hash == 0 || self.contains(hash) || self.hashes.len() >= MAX_FAVORITES {
            return false;
        }
        self.hashes.push(hash);
        true
    }

    pub fn remove(&mut self, hash: u32) -> bool {
        let before = self.hashes.len();
        self.hashes.retain(|&h| h != hash);
        self.hashes.len() != before
    }

    /// Returns whether `hash` is a favorite afterwards.
    pub fn toggle(&mut self, hash: u32) -> bool {
        if self.remove(hash) {
            false
        } else {
            self.add(hash)
        }
    }

    pub fn serialize(&self) -> String {
        self.hashes.iter().map(|h| format!("{h:08X}")).collect::<Vec<_>>().join(",")
    }

    pub fn parse(raw: &str) -> Self {
        let mut list = Self::default();
        for part in raw.split(',') {
            let t = part.trim().trim_start_matches("0x").trim_start_matches("0X");
            if let Ok(h) = u32::from_str_radix(t, 16) {
                list.add(h);
            }
        }
        list
    }
}

#[cfg(test)]
pub fn format_hud_banner(state: PlaybackState, title: &str, in_vehicle: bool, wearing_headphones: bool) -> String {
    format_hud_banner_for(state, title, in_vehicle, wearing_headphones, false)
}

/// The banner, knowing whether the source is the game radio (`radio`). On foot the game plays the
/// radio only through headphones, so without them the banner says so instead of "Playing".
pub fn format_hud_banner_for(
    state: PlaybackState,
    title: &str,
    in_vehicle: bool,
    wearing_headphones: bool,
    radio: bool,
) -> String {
    if radio && state.is_playing() && !in_vehicle && !wearing_headphones {
        return format!("Vicefy | Radio: {title} — on foot the game plays the radio only through headphones");
    }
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
        PlaybackState::Paused(PauseReason::Environment) => format!("Vicefy | Auto-Paused: {title}"),
        PlaybackState::Paused(PauseReason::Manual) | PlaybackState::Stopped => format!("Vicefy | Paused: {title}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceMode {
    /// GTA VI built-in radio stations.
    Radio,
    /// Multi-station custom radio deck (`mods\viper-vicefy\stations\<Name>\` & legacy subfolders).
    CustomStation,
    /// Flat local files directly inside `mods\viper-vicefy\music\`.
    Local,
}

impl SourceMode {
    pub fn uses_external_audio(self) -> bool {
        matches!(self, Self::CustomStation | Self::Local)
    }
}

/// Saved resume cursor when the chase soundtrack temporarily takes over audio playback.
#[derive(Clone, Copy, Debug)]
enum ResumeTarget {
    Local { idx: usize, ms: u64 },
    Custom { station_idx: usize, track_idx: usize, ms: u64 },
}

pub struct Phone {
    // Settings (saved by `prefs`).
    pub enabled: bool,
    pub require_headphones: bool,
    pub now_playing_hud: bool,
    pub auto_pause_env: bool,
    pub volume: u8,
    pub favorites: FavoriteList,

    // v0.3.0 Custom Radio & 3D Car Stereo settings (saved by `prefs`).
    pub stations_folder: String,
    pub live_radio_clock: bool,
    pub custom_shuffle: bool,
    pub spatial_car_stereo: bool,
    pub keep_car_radio_on_exit: bool,

    pub playback: PlaybackState,
    pub source: SourceMode,
    pub catalog: StationCatalog,
    /// Stations locked by station focus or vanilla car radio mute (unlocked on pause/switch/unload).
    pub locked_by_us: Vec<u32>,
    vanilla_muted_for_custom: bool,

    // Multi-station custom radio state.
    pub custom_stations: Vec<CustomStation>,
    pub custom_station_idx: usize,
    pub custom_track_idx: usize,
    stations_dir: String,
    rng: u64,

    // Flat local library (`mods\viper-vicefy\music\`).
    pub local_tracks: Vec<Track>,
    pub local_idx: usize,
    local_dir: String,

    /// External audio backend is active for Phone (ours, not the chase soundtrack's).
    audio_opened: bool,
    /// The chase soundtrack has the player; phone custom/local playback waits.
    pub held: bool,
    resume_at: Option<ResumeTarget>,

    // Spatial 3D car stereo tracker.
    pub spatial_tracker: VehicleRadioTracker,

    pub headphone_hashes: Vec<u32>,
    headphone_cursor: usize,
    equip_in_flight: bool,
    pub want_radio_headphones: bool,

    pub last_in_vehicle: bool,
    pub last_wearing_headphones: bool,
    last_live_station: u32,
    hud_active: bool,
}

pub fn beep(g: &Game<'_>, ok: bool) {
    let _ = audio::play_frontend(g, MENU_SOUNDS, if ok { SOUND_OK } else { SOUND_NO });
}

pub fn resolve_station_name(g: &Game<'_>, hash: u32) -> String {
    if hash == RadioStation::named("OFF").hash() {
        return "Radio OFF".to_string();
    }
    match g.text(hash) {
        Some(label) if !label.trim().is_empty() => label.trim().to_string(),
        _ => format!("Station 0x{hash:08X}"),
    }
}

impl Phone {
    pub fn new() -> Self {
        Self {
            enabled: true,
            require_headphones: false,
            now_playing_hud: true,
            auto_pause_env: true,
            volume: 75,
            favorites: FavoriteList::default(),
            stations_folder: stations::DEFAULT_STATIONS_FOLDER.to_string(),
            live_radio_clock: true,
            custom_shuffle: true,
            spatial_car_stereo: true,
            keep_car_radio_on_exit: true,
            playback: PlaybackState::Stopped,
            source: SourceMode::Radio,
            catalog: StationCatalog::default(),
            locked_by_us: Vec::new(),
            vanilla_muted_for_custom: false,
            custom_stations: Vec::new(),
            custom_station_idx: 0,
            custom_track_idx: 0,
            stations_dir: String::new(),
            rng: 0x517C_C1B7_2722_0A95,
            local_tracks: Vec::new(),
            local_idx: 0,
            local_dir: String::new(),
            audio_opened: false,
            held: false,
            resume_at: None,
            spatial_tracker: VehicleRadioTracker::default(),
            headphone_hashes: Vec::new(),
            headphone_cursor: 0,
            equip_in_flight: false,
            want_radio_headphones: false,
            last_in_vehicle: false,
            last_wearing_headphones: false,
            last_live_station: 0,
            hud_active: false,
        }
    }

    pub fn local_dir_display(&self) -> String {
        files::short_display_path(&self.local_dir, files::resolve_game_dir().as_deref())
    }

    pub fn stations_dir_display(&self) -> String {
        files::short_display_path(&self.stations_dir, files::resolve_game_dir().as_deref())
    }

    pub fn current_custom_station(&self) -> Option<&CustomStation> {
        self.custom_stations.get(self.custom_station_idx)
    }

    pub fn total_custom_tracks(&self) -> usize {
        self.custom_stations.iter().map(|s| s.track_count()).sum()
    }

    pub fn refresh_stations(&mut self, g: &Game<'_>, preferred: Option<u32>) {
        let preferred = self.catalog.current().map(|s| s.hash).or(preferred);
        let mut hashes: Vec<u32> = audio::radio_stations(g).into_iter().map(|s| s.hash()).collect();
        // Stations we locked are hidden from the game's list; keep them in ours.
        for &h in &self.locked_by_us {
            if !hashes.contains(&h) {
                hashes.push(h);
            }
        }
        let entries = hashes
            .into_iter()
            .map(|hash| StationEntry { hash, name: resolve_station_name(g, hash) })
            .collect();
        self.catalog.set_stations(entries, preferred);
    }

    pub fn rescan_local_music(&mut self) {
        let resolved = files::resolve_library_folder(
            "",
            LOCAL_MUSIC_REL,
            files::LibraryKind::Music,
            true,
        );
        self.local_dir = resolved.path;
        self.local_tracks = stations::collect_shallow_tracks(&self.local_dir);
        vlog!(
            "vicefy: local music: {} track(s) in {} [{}] (searched: {})",
            self.local_tracks.len(),
            self.local_dir,
            resolved.reason,
            resolved.searched.join(" | "),
        );
        if self.local_idx >= self.local_tracks.len() {
            self.local_idx = 0;
        }
        if !self.local_tracks.is_empty() && player::is_available() && self.source == SourceMode::Radio {
            self.source = SourceMode::Local;
        }
    }

    /// Scans `mods\viper-vicefy\stations\<Station Name>\` and legacy subfolders under `music\`.
    pub fn rescan_custom_stations(&mut self, seed: u64, preferred_name: Option<&str>) -> usize {
        self.rng ^= seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_F0F0_0F0F;
        let _ = stations::xorshift64(&mut self.rng);

        let stations_resolved = files::resolve_library_folder(
            &self.stations_folder,
            stations::DEFAULT_STATIONS_FOLDER,
            files::LibraryKind::Stations,
            files::same_folder(&self.stations_folder, stations::DEFAULT_STATIONS_FOLDER),
        );
        self.stations_dir = stations_resolved.path;

        let local_resolved = files::resolve_library_folder(
            "",
            LOCAL_MUSIC_REL,
            files::LibraryKind::Music,
            true,
        );
        self.local_dir = local_resolved.path;

        let keep_name = preferred_name
            .map(String::from)
            .or_else(|| self.current_custom_station().map(|s| s.name.clone()));

        self.custom_stations = stations::scan_custom_stations(&self.stations_dir, &self.local_dir, seed);
        vlog!(
            "vicefy: custom stations: {} station(s) from {} [{}] (searched: {})",
            self.custom_stations.len(),
            self.stations_dir,
            stations_resolved.reason,
            stations_resolved.searched.join(" | "),
        );
        self.custom_station_idx = keep_name
            .and_then(|n| self.custom_stations.iter().position(|s| s.name.eq_ignore_ascii_case(&n)))
            .unwrap_or(0);
        if let Some(st) = self.custom_stations.get(self.custom_station_idx) {
            if self.custom_track_idx >= st.track_count() {
                self.custom_track_idx = 0;
            }
        } else {
            self.custom_track_idx = 0;
        }

        // Prefer custom stations on first launch if the user created subfolder stations.
        let has_named_subfolder = self
            .custom_stations
            .iter()
            .any(|s| !s.name.eq_ignore_ascii_case("My Music"));
        if has_named_subfolder && player::is_available() && !self.playback.is_playing() {
            self.source = SourceMode::CustomStation;
        }
        self.custom_stations.len()
    }

    fn is_wearing_headphones(&self, g: &Game<'_>) -> bool {
        if self.headphone_hashes.is_empty() {
            return false;
        }
        let Ok(me) = g.player() else { return false };
        let Ok(outfit) = Outfit::of(g, &me) else { return false };
        let items = outfit.items(g);
        outfit.release(g);
        items.iter().any(|it| self.headphone_hashes.binary_search(&it.hash).is_ok())
    }

    fn is_in_water(&self, g: &Game<'_>) -> bool {
        let Ok(me) = g.player() else { return false };
        let Ok(pos) = me.position() else { return false };
        matches!(g.water_height(pos), Ok(Some(wh)) if wh.is_finite() && pos.z <= wh + WATER_SURFACE_MARGIN_M)
    }

    /// Whether the car stereo is currently broadcasting outside an exited vehicle.
    pub fn is_outside_car_stereo(&self) -> bool {
        self.source.uses_external_audio()
            && self.playback.is_playing()
            && self.keep_car_radio_on_exit
            && !self.last_in_vehicle
            && !self.last_wearing_headphones
            && self.spatial_tracker.last_dsp.is_some_and(|d| d.outside_vehicle)
    }

    pub fn current_gate(&mut self, g: &Game<'_>) -> PlaybackGate {
        let in_vehicle = g.player().ok().is_some_and(|me| me.vehicle().ok().flatten().is_some());
        let wearing = self.is_wearing_headphones(g);
        self.last_in_vehicle = in_vehicle;
        self.last_wearing_headphones = wearing;

        // If custom/local radio is playing from a parked car we stepped out of, headphones are not
        // required on foot — you hear the car's speakers in 3D as you walk away!
        let car_stereo_active = in_vehicle
            || (self.source.uses_external_audio()
                && self.keep_car_radio_on_exit
                && self.playback.is_playing()
                && self.spatial_tracker.has_anchor());

        evaluate_playback_gate(
            self.require_headphones,
            self.auto_pause_env,
            car_stereo_active,
            wearing,
            g.cutscene_active(),
            self.is_in_water(g),
        )
    }

    pub fn active_title(&self, g: &Game<'_>) -> String {
        match self.source {
            SourceMode::CustomStation => match self.custom_stations.get(self.custom_station_idx) {
                Some(st) => match st.tracks.get(self.custom_track_idx) {
                    Some(tr) => format!("{} — {}", st.name, tr.title),
                    None => st.name.clone(),
                },
                None => "No Custom Stations".to_string(),
            },
            SourceMode::Local => self
                .local_tracks
                .get(self.local_idx)
                .map_or_else(|| "No Local Tracks".to_string(), |t| t.title.clone()),
            SourceMode::Radio => match (self.catalog.current(), audio::player_radio_station(g)) {
                (Some(st), _) => st.name.clone(),
                (None, Some(live)) => resolve_station_name(g, live.hash()),
                (None, None) => "No Station Selected".to_string(),
            },
        }
    }

    pub fn show_hud(&mut self, g: &Game<'_>) {
        if !self.now_playing_hud {
            return;
        }
        let msg = if self.is_outside_car_stereo() {
            if let Some(dsp) = self.spatial_tracker.last_dsp {
                let tag = if dsp.muffled { "3D Car Stereo • Muffled" } else { "3D Car Stereo" };
                format!("Vicefy | Playing: {} [{tag} {:.0}m]", self.active_title(g), dsp.distance_m)
            } else {
                format_hud_banner_for(
                    self.playback,
                    &self.active_title(g),
                    self.last_in_vehicle,
                    self.last_wearing_headphones,
                    false,
                )
            }
        } else {
            format_hud_banner_for(
                self.playback,
                &self.active_title(g),
                self.last_in_vehicle,
                self.last_wearing_headphones,
                self.source == SourceMode::Radio,
            )
        };
        let _ = g.help_text(&msg, HUD_BANNER_MS);
        self.hud_active = true;
    }

    pub fn clear_hud(&mut self, g: &Game<'_>) {
        if self.hud_active {
            let _ = g.clear_help_text();
            self.hud_active = false;
        }
    }

    pub fn restore_locked_stations(&mut self, g: &Game<'_>) {
        for hash in core::mem::take(&mut self.locked_by_us) {
            RadioStation(hash).set_locked(g, false);
        }
        self.vanilla_muted_for_custom = false;
    }

    /// Points the radio wheel at `target`: unlocks it and locks every other station except OFF.
    fn focus_radio_station(&mut self, g: &Game<'_>, target: u32) {
        self.restore_locked_stations(g);
        let off = RadioStation::named("OFF").hash();
        RadioStation(target).set_locked(g, false);
        for st in &self.catalog.stations {
            if st.hash != target && st.hash != off {
                RadioStation(st.hash).set_locked(g, true);
                self.locked_by_us.push(st.hash);
            }
        }
        self.vanilla_muted_for_custom = false;
    }

    /// Mutes GTA VI's built-in car radio cleanly (leaving only `OFF` unlocked) while a custom
    /// station or local track plays in a vehicle — preventing any double-music overlap.
    fn mute_vanilla_radio(&mut self, g: &Game<'_>) {
        if self.vanilla_muted_for_custom {
            return;
        }
        if self.catalog.stations.is_empty() {
            self.refresh_stations(g, None);
        }
        self.restore_locked_stations(g);
        let off = RadioStation::named("OFF").hash();
        for st in &self.catalog.stations {
            if st.hash != off {
                RadioStation(st.hash).set_locked(g, true);
                self.locked_by_us.push(st.hash);
            }
        }
        self.vanilla_muted_for_custom = true;
    }

    /// After the stock radio starts: on foot without headphones, ask for the game's headphones.
    fn request_radio_headphones(&mut self) {
        if self.source == SourceMode::Radio
            && self.playback.is_playing()
            && !self.last_in_vehicle
            && !self.last_wearing_headphones
            && !self.headphone_hashes.is_empty()
        {
            self.want_radio_headphones = true;
        }
    }

    pub fn take_radio_headphones_request(&mut self) -> bool {
        core::mem::take(&mut self.want_radio_headphones)
            && !self.last_in_vehicle
            && !self.last_wearing_headphones
            && !self.equip_in_flight
    }

    fn close_audio(&mut self) {
        if self.audio_opened {
            self.save_active_custom_position();
            player::close();
            self.audio_opened = false;
        }
    }

    fn save_active_custom_position(&mut self) {
        if self.source == SourceMode::CustomStation {
            if let Some(st) = self.custom_stations.get_mut(self.custom_station_idx) {
                st.last_track_idx = self.custom_track_idx;
                st.last_pos_ms = player::position_ms();
            }
        }
    }

    /// Starts the current flat local track (`SourceMode::Local`).
    fn open_local(&mut self, g: &Game<'_>) -> bool {
        let Some(track) = self.local_tracks.get(self.local_idx).cloned() else {
            return false;
        };
        let from = match self.resume_at.take() {
            Some(ResumeTarget::Local { idx, ms }) if idx == self.local_idx => ms,
            _ => 0,
        };
        player::reset_spatial_dsp(self.volume);
        let is_stream = track.is_url();
        self.audio_opened = player::play_source(&track.path, self.volume, from, is_stream).is_ok();
        if self.audio_opened {
            if self.last_in_vehicle {
                self.mute_vanilla_radio(g);
            }
            self.apply_spatial_now(g);
        }
        self.audio_opened
    }

    /// Starts the active custom station track at `from_ms`.
    fn open_custom_track(&mut self, g: &Game<'_>, from_ms: u64) -> bool {
        let Some(st) = self.custom_stations.get(self.custom_station_idx) else {
            return false;
        };
        let Some(track) = st.tracks.get(self.custom_track_idx).cloned() else {
            return false;
        };
        let is_stream = track.is_url();
        let seek_ms = if is_stream { 0 } else { from_ms };
        player::reset_spatial_dsp(self.volume);
        self.audio_opened = player::play_source(&track.path, self.volume, seek_ms, is_stream).is_ok();
        if self.audio_opened {
            vlog!(
                "vicefy: custom station [{}] -> \"{}\" (seek={}ms, stream={})",
                st.name,
                track.title,
                seek_ms,
                is_stream
            );
            if self.last_in_vehicle {
                self.mute_vanilla_radio(g);
            }
            self.apply_spatial_now(g);
        }
        self.audio_opened
    }

    /// The chase soundtrack takes the player: remember where our track was and close it.
    pub fn hold_audio(&mut self) {
        if self.held {
            return;
        }
        self.held = true;
        if self.audio_opened {
            let ms = player::position_ms();
            self.resume_at = match self.source {
                SourceMode::Local => Some(ResumeTarget::Local { idx: self.local_idx, ms }),
                SourceMode::CustomStation => Some(ResumeTarget::Custom {
                    station_idx: self.custom_station_idx,
                    track_idx: self.custom_track_idx,
                    ms,
                }),
                SourceMode::Radio => None,
            };
            self.close_audio();
        }
    }

    /// The chase is over: carry on with custom/local music where it stopped (or live clock).
    pub fn release_audio(&mut self, g: &Game<'_>) {
        if !self.held {
            return;
        }
        self.held = false;
        if !self.enabled || !self.playback.is_playing() {
            return;
        }
        match self.source {
            SourceMode::Local => {
                if self.open_local(g) {
                    self.show_hud(g);
                }
            }
            SourceMode::CustomStation => {
                let target = self.resume_at.take();
                let (st_idx, tr_idx, from_ms) = if self.live_radio_clock {
                    let now = g.now_ms();
                    let shuffle = self.custom_shuffle;
                    if let Some(st) = self.custom_stations.get_mut(self.custom_station_idx) {
                        if let Some((idx, pos)) = st.tune_position(now, true, shuffle) {
                            (self.custom_station_idx, idx, pos)
                        } else {
                            return;
                        }
                    } else {
                        return;
                    }
                } else if let Some(ResumeTarget::Custom { station_idx, track_idx, ms }) = target {
                    (station_idx, track_idx, ms)
                } else {
                    (self.custom_station_idx, self.custom_track_idx, 0)
                };
                if st_idx < self.custom_stations.len() {
                    self.custom_station_idx = st_idx;
                    self.custom_track_idx = tr_idx;
                    if self.open_custom_track(g, from_ms) {
                        self.show_hud(g);
                    }
                }
            }
            SourceMode::Radio => {}
        }
    }

    fn apply_playback_start(&mut self, g: &Game<'_>) {
        match self.source {
            SourceMode::CustomStation if self.custom_stations.is_empty() => {
                self.source = if !self.local_tracks.is_empty() {
                    SourceMode::Local
                } else {
                    SourceMode::Radio
                };
                self.apply_playback_start(g);
            }
            SourceMode::CustomStation => {
                if self.held {
                    return;
                }
                if self.audio_opened && !self.live_radio_clock {
                    player::resume();
                    if self.last_in_vehicle {
                        self.mute_vanilla_radio(g);
                    }
                    self.apply_spatial_now(g);
                } else {
                    let now = g.now_ms();
                    let live = self.live_radio_clock;
                    let shuffle = self.custom_shuffle;
                    if let Some(st) = self.custom_stations.get_mut(self.custom_station_idx) {
                        if let Some((idx, pos)) = st.tune_position(now, live, shuffle) {
                            self.custom_track_idx = idx;
                            self.open_custom_track(g, pos);
                        }
                    }
                }
            }
            SourceMode::Local if self.local_tracks.is_empty() => {
                self.source = if !self.custom_stations.is_empty() {
                    SourceMode::CustomStation
                } else {
                    SourceMode::Radio
                };
                self.apply_playback_start(g);
            }
            SourceMode::Local => {
                if self.held {
                    return;
                }
                if self.audio_opened {
                    player::resume();
                    if self.last_in_vehicle {
                        self.mute_vanilla_radio(g);
                    }
                    self.apply_spatial_now(g);
                } else {
                    self.open_local(g);
                }
            }
            SourceMode::Radio => {
                self.close_audio();
                if self.catalog.stations.is_empty() {
                    self.refresh_stations(g, None);
                }
                if let Some(st) = self.catalog.current().map(|s| s.hash) {
                    self.focus_radio_station(g, st);
                }
                self.request_radio_headphones();
            }
        }
    }

    fn apply_playback_pause(&mut self, g: &Game<'_>) {
        if self.audio_opened {
            self.save_active_custom_position();
            player::pause();
        }
        self.restore_locked_stations(g);
    }

    fn after_chase_note(&self, g: &Game<'_>) {
        if self.held && self.source.uses_external_audio() && self.playback.is_playing() {
            let _ = g.notify("Vicefy: your music carries on after the chase");
        }
    }

    fn gate_refused(&mut self, g: &Game<'_>, gate: PlaybackGate) -> bool {
        if gate == PlaybackGate::Allowed {
            return false;
        }
        beep(g, false);
        if gate == PlaybackGate::BlockedNoHeadphones {
            let _ = g.notify("Put on headphones/earbuds to listen to Vicefy!");
        }
        true
    }

    pub fn toggle_play_pause(&mut self, g: &Game<'_>) {
        let gate = self.current_gate(g);
        let (next, ok) = transition_play_pause(self.playback, gate);
        self.playback = next;
        if !ok {
            beep(g, false);
            let _ = g.notify(match gate {
                PlaybackGate::BlockedNoHeadphones => "Put on headphones/earbuds to listen to Vicefy!",
                _ => "Vicefy paused during cutscene / water",
            });
        } else {
            beep(g, true);
            if self.playback.is_playing() {
                self.apply_playback_start(g);
                self.after_chase_note(g);
            } else {
                self.apply_playback_pause(g);
            }
        }
        self.show_hud(g);
    }

    /// Skips to the next track (Custom Station / Local) or next GTA VI radio station (`Num 8`).
    pub fn next_track(&mut self, g: &Game<'_>) {
        let gate = self.current_gate(g);
        if self.gate_refused(g, gate) {
            self.playback = transition_on_gate_change(self.playback, gate);
            self.show_hud(g);
            return;
        }
        if self.source == SourceMode::CustomStation && !self.custom_stations.is_empty() {
            let shuffle = self.custom_shuffle;
            let mut rng = self.rng;
            let next_idx = self
                .custom_stations
                .get_mut(self.custom_station_idx)
                .and_then(|st| st.next_track(&mut rng, shuffle));
            self.rng = rng;
            if let Some(idx) = next_idx {
                self.custom_track_idx = idx;
                self.resume_at = None;
                self.playback = PlaybackState::Playing;
                if self.held {
                    self.after_chase_note(g);
                } else {
                    self.open_custom_track(g, 0);
                }
                beep(g, true);
                self.show_hud(g);
                return;
            }
        }
        if self.source == SourceMode::Local && !self.local_tracks.is_empty() {
            self.local_idx = (self.local_idx + 1) % self.local_tracks.len();
            self.resume_at = None;
            self.playback = PlaybackState::Playing;
            if self.held {
                self.after_chase_note(g);
            } else {
                self.open_local(g);
            }
            beep(g, true);
            self.show_hud(g);
            return;
        }
        self.source = SourceMode::Radio;
        if self.catalog.stations.is_empty() {
            self.refresh_stations(g, None);
        }
        if let Some(next) = self.catalog.next_station().map(|s| s.hash) {
            self.playback = PlaybackState::Playing;
            self.focus_radio_station(g, next);
            self.request_radio_headphones();
            beep(g, true);
            self.show_hud(g);
        } else {
            beep(g, false);
            let _ = g.notify("Vicefy: No radio stations available");
        }
    }

    /// Tunes to a custom station by index (optionally starting on a specific track index).
    pub fn play_custom_station(&mut self, g: &Game<'_>, station_idx: usize, track_override: Option<usize>) {
        let gate = self.current_gate(g);
        if self.gate_refused(g, gate) || station_idx >= self.custom_stations.len() {
            return;
        }
        self.save_active_custom_position();
        self.source = SourceMode::CustomStation;
        self.custom_station_idx = station_idx;
        self.resume_at = None;

        let now = g.now_ms();
        let live = self.live_radio_clock;
        let shuffle = self.custom_shuffle;
        let Some((track_idx, from_ms)) = (match track_override {
            Some(ti) => self.custom_stations[station_idx]
                .select_track(ti, shuffle)
                .map(|i| (i, 0u64)),
            None => self.custom_stations[station_idx].tune_position(now, live, shuffle),
        }) else {
            beep(g, false);
            return;
        };

        self.custom_track_idx = track_idx;
        self.playback = PlaybackState::Playing;
        if self.held {
            beep(g, true);
            self.after_chase_note(g);
        } else if self.open_custom_track(g, from_ms) {
            beep(g, true);
            self.show_hud(g);
        } else {
            beep(g, false);
            let _ = g.notify("Vicefy: Could not start custom station playback");
        }
    }

    /// Switches to the next custom station (`vicefy_next_station`).
    pub fn next_custom_station(&mut self, g: &Game<'_>) {
        if self.custom_stations.is_empty() {
            beep(g, false);
            let _ = g.notify(&format!("Vicefy: No custom stations in {}", self.stations_dir_display()));
            return;
        }
        let next = if self.source == SourceMode::CustomStation {
            (self.custom_station_idx + 1) % self.custom_stations.len()
        } else {
            self.custom_station_idx % self.custom_stations.len()
        };
        self.play_custom_station(g, next, None);
    }

    /// Switches to the previous custom station (`vicefy_prev_station`).
    pub fn prev_custom_station(&mut self, g: &Game<'_>) {
        if self.custom_stations.is_empty() {
            beep(g, false);
            let _ = g.notify(&format!("Vicefy: No custom stations in {}", self.stations_dir_display()));
            return;
        }
        let len = self.custom_stations.len();
        let prev = if self.source == SourceMode::CustomStation {
            if self.custom_station_idx == 0 { len - 1 } else { self.custom_station_idx - 1 }
        } else {
            self.custom_station_idx % len
        };
        self.play_custom_station(g, prev, None);
    }

    pub fn play_station(&mut self, g: &Game<'_>, hash: u32) {
        let gate = self.current_gate(g);
        if self.gate_refused(g, gate) {
            return;
        }
        self.close_audio();
        self.resume_at = None;
        self.source = SourceMode::Radio;
        if self.catalog.select_by_hash(hash).is_some() {
            self.playback = PlaybackState::Playing;
            self.focus_radio_station(g, hash);
            self.request_radio_headphones();
            beep(g, true);
            self.show_hud(g);
        }
    }

    pub fn play_local_index(&mut self, g: &Game<'_>, idx: usize) {
        let gate = self.current_gate(g);
        if self.gate_refused(g, gate) || idx >= self.local_tracks.len() {
            return;
        }
        self.restore_locked_stations(g);
        self.source = SourceMode::Local;
        self.local_idx = idx;
        self.resume_at = None;
        self.playback = PlaybackState::Playing;
        if self.held {
            beep(g, true);
            self.after_chase_note(g);
        } else if self.open_local(g) {
            beep(g, true);
            self.show_hud(g);
        } else {
            beep(g, false);
            let _ = g.notify("Vicefy: Could not play audio file");
        }
    }

    /// Cycles the custom/local playback volume.
    pub fn cycle_volume(&mut self) -> u8 {
        let next = VOLUME_STEPS.iter().copied().find(|&v| v > self.volume).unwrap_or(VOLUME_STEPS[0]);
        self.volume = next;
        if self.audio_opened && !self.is_outside_car_stereo() {
            let _ = player::set_volume(next);
        }
        next
    }

    #[cfg(not(test))]
    fn apply_spatial_now(&mut self, g: &Game<'_>) {
        if !self.source.uses_external_audio() || !self.audio_opened || self.held || !self.playback.is_playing() {
            return;
        }
        let in_veh = g.player().ok().is_some_and(|me| me.vehicle().ok().flatten().is_some());
        self.last_in_vehicle = in_veh;
        let (dsp, still_present) = self.spatial_tracker.sample(
            g,
            self.volume,
            in_veh,
            self.last_wearing_headphones,
            self.spatial_car_stereo,
            self.keep_car_radio_on_exit,
        );
        player::set_spatial_dsp(dsp);
        // If we were anchored to an exited car and it despawned, pause cleanly.
        if !in_veh && !self.last_wearing_headphones && self.keep_car_radio_on_exit && !still_present {
            if self.require_headphones {
                self.playback = PlaybackState::Paused(PauseReason::NoHeadphones);
                self.apply_playback_pause(g);
                self.show_hud(g);
            }
        }
    }

    #[cfg(test)]
    fn apply_spatial_now(&mut self, _g: &Game<'_>) {
        player::set_spatial_dsp(SpatialDsp::full_range(self.volume));
    }

    /// Fast ~16 Hz spatial tick for silky-smooth camera stereo pan, distance fade & door muffling.
    pub fn tick_spatial(&mut self, g: &Game<'_>) {
        if !self.enabled || !self.source.uses_external_audio() || !self.playback.is_playing() || !self.audio_opened || self.held {
            return;
        }
        self.apply_spatial_now(g);
    }

    pub fn tick(&mut self, g: &Game<'_>) {
        if !self.enabled {
            return;
        }
        let was_in_vehicle = self.last_in_vehicle;
        let gate = self.current_gate(g);
        let next = transition_on_gate_change(self.playback, gate);
        if next != self.playback {
            self.playback = next;
            if next.is_playing() {
                self.apply_playback_start(g);
            } else {
                self.apply_playback_pause(g);
            }
            self.show_hud(g);
        }

        // Sync vanilla car radio muting when stepping into or out of a vehicle while custom audio plays.
        if self.source.uses_external_audio() && self.playback.is_playing() && !self.held {
            if self.last_in_vehicle && !self.vanilla_muted_for_custom {
                self.mute_vanilla_radio(g);
            } else if !self.last_in_vehicle && self.vanilla_muted_for_custom {
                self.restore_locked_stations(g);
            }
            self.apply_spatial_now(g);
        }

        // Learn real track duration from Media Foundation for exact live-clock broadcast timing.
        if self.source == SourceMode::CustomStation && self.audio_opened && self.playback.is_playing() {
            let dur = player::duration_ms();
            if dur > 0 {
                if let Some(st) = self.custom_stations.get_mut(self.custom_station_idx) {
                    st.record_duration(self.custom_track_idx, dur);
                }
            }
        }

        // Advance automatically when a custom station track or local track ends naturally.
        if self.playback.is_playing() && self.audio_opened && !self.held && player::consume_track_ended() {
            match self.source {
                SourceMode::CustomStation if !self.custom_stations.is_empty() => {
                    let shuffle = self.custom_shuffle;
                    let mut rng = self.rng;
                    let next_idx = self
                        .custom_stations
                        .get_mut(self.custom_station_idx)
                        .and_then(|st| st.next_track(&mut rng, shuffle));
                    self.rng = rng;
                    if let Some(idx) = next_idx {
                        self.custom_track_idx = idx;
                        if self.open_custom_track(g, 0) {
                            self.show_hud(g);
                        }
                    }
                }
                SourceMode::Local if !self.local_tracks.is_empty() => {
                    self.local_idx = (self.local_idx + 1) % self.local_tracks.len();
                    if self.open_local(g) {
                        self.show_hud(g);
                    }
                }
                _ => {}
            }
        }

        // Follow the built-in car radio when in stock Radio mode.
        if !self.last_in_vehicle {
            self.last_live_station = 0;
            return;
        }
        let live = audio::player_radio_station(g).map_or(0, |s| s.hash());
        if live == self.last_live_station {
            return;
        }
        self.last_live_station = live;
        if live != 0 && live != RadioStation::named("OFF").hash() && self.source == SourceMode::Radio {
            let _ = self.catalog.select_by_hash(live);
            if self.now_playing_hud && (self.playback.is_playing() || !was_in_vehicle) {
                let _ = g.help_text(&format!("Vicefy | Car Stereo: {}", resolve_station_name(g, live)), HUD_BANNER_MS);
                self.hud_active = true;
            }
        }
    }

    /// Stops everything the phone player does (turned off, or unload).
    pub fn shutdown(&mut self, g: &Game<'_>) {
        self.close_audio();
        self.resume_at = None;
        self.restore_locked_stations(g);
        self.clear_hud(g);
        #[cfg(not(test))]
        self.spatial_tracker.clear_anchor();
        self.playback = PlaybackState::Stopped;
    }

    /// Takes worn headphones off, or prepares an outfit with the next headphone item from the
    /// catalog.
    pub fn prepare_headphones(&mut self, g: &Game<'_>) -> viper::Result<Option<Outfit>> {
        let me = g.player()?;
        if self.headphone_hashes.is_empty() {
            beep(g, false);
            let _ = g.notify("Vicefy: No headphone items found in wardrobe catalog");
            return Ok(None);
        }
        if self.equip_in_flight {
            viper::log!("vicefy: headphones already being put on");
            let _ = g.notify("Vicefy: Equipping headphones...");
            return Ok(None);
        }
        let outfit = Outfit::of(g, &me)?;
        let worn: Vec<u32> = outfit
            .items(g)
            .iter()
            .map(|it| it.hash)
            .filter(|h| self.headphone_hashes.binary_search(h).is_ok())
            .collect();
        if !worn.is_empty() {
            outfit.release(g);
            for h in worn {
                let _ = me.take_off(h);
            }
            self.last_wearing_headphones = false;
            beep(g, true);
            let _ = g.notify("Vicefy: Took off headphones");
            return Ok(None);
        }
        let total = self.headphone_hashes.len();
        let added = (0..total)
            .map(|a| (self.headphone_cursor + a) % total)
            .find(|&i| outfit.add(g, Item { hash: self.headphone_hashes[i], variant: 0 }).is_ok());
        let Some(i) = added else {
            outfit.release(g);
            viper::log!("vicefy: none of the {total} headphone items fits this character model");
            beep(g, false);
            let _ = g.notify("Vicefy: No compatible headphones for this character model");
            return Ok(None);
        };
        self.headphone_cursor = (i + 1) % total;
        self.equip_in_flight = true;
        viper::log!("vicefy: putting on headphone item {:#010x}", self.headphone_hashes[i]);
        Ok(Some(outfit))
    }

    pub fn headphones_applied(&mut self, g: &Game<'_>, ok: bool) {
        self.equip_in_flight = false;
        viper::log!("vicefy: headphones {}", if ok { "on" } else { "could not be put on" });
        if ok {
            self.last_wearing_headphones = true;
            beep(g, true);
            let _ = g.notify("Vicefy: Headphones equipped!");
            self.tick(g);
        } else {
            beep(g, false);
            let _ = g.notify("Vicefy: Could not equip headphones on this model");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_stations() -> Vec<StationEntry> {
        vec![
            StationEntry { hash: RadioStation::named("OFF").hash(), name: "Radio OFF".to_string() },
            StationEntry { hash: 0x1111_0001, name: "Vice City FM".to_string() },
            StationEntry { hash: 0x2222_0002, name: "Leonida Beats".to_string() },
            StationEntry { hash: 0x3333_0003, name: "Ocean Drive Synth".to_string() },
        ]
    }

    #[test]
    fn station_catalog_cycles_and_skips_off() {
        let mut cat = StationCatalog::default();
        assert!(cat.current().is_none());
        assert!(cat.next_station().is_none());
        cat.set_stations(sample_stations(), None);
        assert_eq!(cat.current().unwrap().hash, 0x1111_0001);
        assert_eq!(cat.next_station().unwrap().hash, 0x2222_0002);
        assert_eq!(cat.next_station().unwrap().hash, 0x3333_0003);
        assert_eq!(cat.next_station().unwrap().hash, 0x1111_0001);
        assert_eq!(cat.select_by_hash(0x2222_0002).unwrap().name, "Leonida Beats");
        cat.set_stations(sample_stations(), None);
        assert_eq!(cat.current().unwrap().hash, 0x2222_0002);
        let mut fresh = StationCatalog::default();
        fresh.set_stations(sample_stations(), Some(0x3333_0003));
        assert_eq!(fresh.current().unwrap().hash, 0x3333_0003);
    }

    #[test]
    fn favorites_add_remove_dedup_and_roundtrip() {
        let mut favs = FavoriteList::default();
        assert!(!favs.add(0));
        assert!(favs.add(0x1111_0001));
        assert!(!favs.add(0x1111_0001));
        assert!(favs.add(0x2222_0002));
        assert_eq!(favs.serialize(), "11110001,22220002");
        assert_eq!(FavoriteList::parse("0x11110001, 22220002, 11110001, nothex, 0"), favs);
        assert!(!favs.toggle(0x1111_0001));
        assert!(favs.toggle(0x1111_0001));
        assert!(favs.remove(0x2222_0002));
        assert!(!favs.remove(0x2222_0002));
    }

    #[test]
    fn headphone_gating_on_foot_vs_vehicle() {
        use PlaybackGate::*;
        assert_eq!(evaluate_playback_gate(false, true, false, false, false, false), Allowed);
        assert_eq!(evaluate_playback_gate(true, true, false, false, false, false), BlockedNoHeadphones);
        assert_eq!(evaluate_playback_gate(true, true, false, true, false, false), Allowed);
        assert_eq!(evaluate_playback_gate(true, true, true, false, false, false), Allowed);
        assert_eq!(evaluate_playback_gate(true, true, false, true, true, false), BlockedEnvironment);
        assert_eq!(evaluate_playback_gate(false, true, false, false, false, true), BlockedEnvironment);
        assert_eq!(evaluate_playback_gate(false, false, false, false, true, true), Allowed);
    }

    #[test]
    fn play_pause_and_auto_resume_transitions() {
        let (st, ok) = transition_play_pause(PlaybackState::Stopped, PlaybackGate::Allowed);
        assert!(ok && st == PlaybackState::Playing);
        let st = transition_on_gate_change(st, PlaybackGate::BlockedEnvironment);
        assert_eq!(st, PlaybackState::Paused(PauseReason::Environment));
        let st = transition_on_gate_change(st, PlaybackGate::Allowed);
        assert_eq!(st, PlaybackState::Playing);
        let st = transition_on_gate_change(st, PlaybackGate::BlockedNoHeadphones);
        assert_eq!(st, PlaybackState::Paused(PauseReason::NoHeadphones));
        let st = transition_on_gate_change(st, PlaybackGate::Allowed);
        assert_eq!(st, PlaybackState::Playing);
        let (st, ok) = transition_play_pause(st, PlaybackGate::Allowed);
        assert!(ok && st == PlaybackState::Paused(PauseReason::Manual));
        assert_eq!(transition_on_gate_change(st, PlaybackGate::Allowed), st);
        let (st, ok) = transition_play_pause(PlaybackState::Stopped, PlaybackGate::BlockedNoHeadphones);
        assert!(!ok && st == PlaybackState::Paused(PauseReason::NoHeadphones));
    }

    #[test]
    fn hud_banner() {
        assert_eq!(
            format_hud_banner(PlaybackState::Playing, "Vice City FM", false, true),
            "Vicefy | Playing: Vice City FM [Headphones]"
        );
        assert_eq!(
            format_hud_banner(PlaybackState::Playing, "Vice City FM", true, false),
            "Vicefy | Playing: Vice City FM [Car Stereo]"
        );
        assert!(format_hud_banner(PlaybackState::Paused(PauseReason::NoHeadphones), "x", false, false)
            .contains("headphones/earbuds"));
        assert!(format_hud_banner_for(PlaybackState::Playing, "Vice City FM", false, false, true)
            .contains("only through headphones"));
        assert_eq!(
            format_hud_banner_for(PlaybackState::Playing, "Vice City FM", false, true, true),
            "Vicefy | Playing: Vice City FM [Headphones]"
        );
        assert_eq!(
            format_hud_banner_for(PlaybackState::Playing, "Vice City FM", true, false, true),
            "Vicefy | Playing: Vice City FM [Car Stereo]"
        );
    }

    #[test]
    fn hold_without_open_track_just_marks_held() {
        let mut p = Phone::new();
        p.hold_audio();
        assert!(p.held);
        assert!(p.resume_at.is_none());
    }
}
