//! The phone player: GTA VI radio stations (browse, favorite, focus the radio wheel on one) and
//! your own MP3/WAV files from `mods\viper-vicefy\music\`, with a Now Playing banner, auto-pause
//! in cutscenes and water, and an optional "require headphones on foot" mode.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viper::appearance::{Item, Outfit};
use viper::audio::{self, RadioStation};
use viper::Game;

use crate::files::{self, Track};
use crate::player;

/// The local music folder, relative to the game folder.
pub const LOCAL_MUSIC_REL: &str = "mods\\viper-vicefy\\music";

/// HUD frontend sound set and cues (GTA VI 1.0.2.1).
const MENU_SOUNDS: u32 = 0xC39B_8368;
const SOUND_OK: u32 = 0x2290_93E8;
const SOUND_NO: u32 = 0x9437_2832;

pub const POLL_INTERVAL_MS: u64 = 450;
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
pub fn evaluate_playback_gate(require_headphones: bool, auto_pause_env: bool, in_vehicle: bool, wearing_headphones: bool, in_cutscene: bool, in_water: bool) -> PlaybackGate {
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

/// The radio stations, cycled with wrap-around (skipping `OFF`).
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
        let idx = (0..len).map(|o| (start + o) % len).find(|&i| self.stations[i].hash != off || len == 1).unwrap_or(start);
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
pub fn format_hud_banner_for(state: PlaybackState, title: &str, in_vehicle: bool, wearing_headphones: bool, radio: bool) -> String {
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
        PlaybackState::Paused(PauseReason::NoHeadphones) => "Vicefy | Paused — Put on headphones/earbuds to listen!".to_string(),
        PlaybackState::Paused(PauseReason::Environment) => format!("Vicefy | Auto-Paused: {title}"),
        PlaybackState::Paused(PauseReason::Manual) | PlaybackState::Stopped => format!("Vicefy | Paused: {title}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceMode {
    /// GTA VI radio stations.
    Radio,
    /// Local `.mp3` / `.wav` files.
    Local,
}

pub struct Phone {
    // Settings (saved by `prefs`).
    pub enabled: bool,
    pub require_headphones: bool,
    pub now_playing_hud: bool,
    pub auto_pause_env: bool,
    pub volume: u8,
    pub favorites: FavoriteList,

    pub playback: PlaybackState,
    pub source: SourceMode,
    pub catalog: StationCatalog,
    /// Stations locked by the station focus (unlocked again on pause and unload).
    pub locked_by_us: Vec<u32>,
    pub local_tracks: Vec<Track>,
    pub local_idx: usize,
    local_dir: String,
    /// The local track is open in the player (ours, not the chase soundtrack's).
    mci_opened: bool,
    /// The chase soundtrack has the player; local playback waits.
    pub held: bool,
    /// Where the local track was when the chase took over: `(track index, ms)`.
    resume_at: Option<(usize, u64)>,

    pub headphone_hashes: Vec<u32>,
    headphone_cursor: usize,
    equip_in_flight: bool,
    /// The radio was started on foot without headphones: put the game's headphones on (the
    /// game plays the radio on foot only through them). Handled by the app's poll.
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
            playback: PlaybackState::Stopped,
            source: SourceMode::Radio,
            catalog: StationCatalog::default(),
            locked_by_us: Vec::new(),
            local_tracks: Vec::new(),
            local_idx: 0,
            local_dir: String::new(),
            mci_opened: false,
            held: false,
            resume_at: None,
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

    pub fn refresh_stations(&mut self, g: &Game<'_>, preferred: Option<u32>) {
        let preferred = self.catalog.current().map(|s| s.hash).or(preferred);
        let mut hashes: Vec<u32> = audio::radio_stations(g).into_iter().map(|s| s.hash()).collect();
        // Stations we locked are hidden from the game's list; keep them in ours.
        for &h in &self.locked_by_us {
            if !hashes.contains(&h) {
                hashes.push(h);
            }
        }
        let entries = hashes.into_iter().map(|hash| StationEntry { hash, name: resolve_station_name(g, hash) }).collect();
        self.catalog.set_stations(entries, preferred);
    }

    pub fn rescan_local_music(&mut self) {
        if self.local_dir.is_empty() {
            self.local_dir = match files::resolve_game_dir() {
                Some(gd) => files::join_path(&gd, LOCAL_MUSIC_REL),
                None => LOCAL_MUSIC_REL.to_string(),
            };
        }
        files::ensure_dir_all(&self.local_dir);
        self.local_tracks = files::scan_audio_dir(&self.local_dir);
        if self.local_idx >= self.local_tracks.len() {
            self.local_idx = 0;
        }
        if !self.local_tracks.is_empty() && player::is_available() {
            self.source = SourceMode::Local;
        }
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

    pub fn current_gate(&mut self, g: &Game<'_>) -> PlaybackGate {
        let in_vehicle = g.player().ok().is_some_and(|me| me.vehicle().ok().flatten().is_some());
        let wearing = self.is_wearing_headphones(g);
        self.last_in_vehicle = in_vehicle;
        self.last_wearing_headphones = wearing;
        evaluate_playback_gate(self.require_headphones, self.auto_pause_env, in_vehicle, wearing, g.cutscene_active(), self.is_in_water(g))
    }

    pub fn active_title(&self, g: &Game<'_>) -> String {
        match self.source {
            SourceMode::Local => self.local_tracks.get(self.local_idx).map_or_else(|| "No Local Tracks".to_string(), |t| t.title.clone()),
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
        let msg = format_hud_banner_for(self.playback, &self.active_title(g), self.last_in_vehicle, self.last_wearing_headphones, self.source == SourceMode::Radio);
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
    }

    /// After the radio starts: on foot without headphones, ask for the game's headphones.
    fn request_radio_headphones(&mut self) {
        if self.source == SourceMode::Radio && self.playback.is_playing() && !self.last_in_vehicle && !self.last_wearing_headphones && !self.headphone_hashes.is_empty() {
            self.want_radio_headphones = true;
        }
    }

    /// Takes the pending headphone request (see [`Phone::want_radio_headphones`]).
    pub fn take_radio_headphones_request(&mut self) -> bool {
        core::mem::take(&mut self.want_radio_headphones) && !self.last_in_vehicle && !self.last_wearing_headphones && !self.equip_in_flight
    }

    fn close_local(&mut self) {
        if self.mci_opened {
            player::close();
            self.mci_opened = false;
        }
    }

    /// Starts the current local track, at `from_ms` when it is the one that was interrupted.
    fn open_local(&mut self) -> bool {
        let Some(track) = self.local_tracks.get(self.local_idx) else {
            return false;
        };
        let from = match self.resume_at.take() {
            Some((idx, ms)) if idx == self.local_idx => ms,
            _ => 0,
        };
        self.mci_opened = player::play(&track.path, self.volume, from).is_ok();
        self.mci_opened
    }

    /// The chase soundtrack takes the player: remember where the local track was and close it.
    pub fn hold_audio(&mut self) {
        if self.held {
            return;
        }
        self.held = true;
        if self.mci_opened {
            if let Some(ms) = player::position_ms() {
                self.resume_at = Some((self.local_idx, ms));
            }
            self.close_local();
        }
    }

    /// The chase is over: carry on with the local track where it stopped.
    pub fn release_audio(&mut self, g: &Game<'_>) {
        if !self.held {
            return;
        }
        self.held = false;
        if self.enabled && self.playback.is_playing() && self.source == SourceMode::Local && self.open_local() {
            self.show_hud(g);
        }
    }

    fn apply_playback_start(&mut self, g: &Game<'_>) {
        match self.source {
            SourceMode::Local if self.local_tracks.is_empty() => {
                self.source = SourceMode::Radio;
                self.apply_playback_start(g);
            }
            SourceMode::Local => {
                if self.held {
                    return;
                }
                if self.mci_opened && player::resume().is_ok() {
                    let _ = player::set_volume(self.volume);
                } else {
                    self.open_local();
                }
            }
            SourceMode::Radio => {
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
        if self.mci_opened {
            let _ = player::pause();
        }
        self.restore_locked_stations(g);
    }

    fn after_chase_note(&self, g: &Game<'_>) {
        if self.held && self.source == SourceMode::Local && self.playback.is_playing() {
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

    pub fn next_track(&mut self, g: &Game<'_>) {
        let gate = self.current_gate(g);
        if self.gate_refused(g, gate) {
            self.playback = transition_on_gate_change(self.playback, gate);
            self.show_hud(g);
            return;
        }
        if self.source == SourceMode::Local && !self.local_tracks.is_empty() {
            self.local_idx = (self.local_idx + 1) % self.local_tracks.len();
            self.resume_at = None;
            self.playback = PlaybackState::Playing;
            if self.held {
                self.after_chase_note(g);
            } else {
                self.open_local();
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

    pub fn play_station(&mut self, g: &Game<'_>, hash: u32) {
        let gate = self.current_gate(g);
        if self.gate_refused(g, gate) {
            return;
        }
        self.close_local();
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
        } else if self.open_local() {
            beep(g, true);
            self.show_hud(g);
        } else {
            beep(g, false);
            let _ = g.notify("Vicefy: Could not play audio file");
        }
    }

    /// Cycles the local playback volume.
    pub fn cycle_volume(&mut self) -> u8 {
        let next = VOLUME_STEPS.iter().copied().find(|&v| v > self.volume).unwrap_or(VOLUME_STEPS[0]);
        self.volume = next;
        if self.mci_opened {
            let _ = player::set_volume(next);
        }
        next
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

        // The local track ended: next one.
        if self.source == SourceMode::Local && self.playback.is_playing() && self.mci_opened && !self.local_tracks.is_empty() && !player::is_playing() {
            self.local_idx = (self.local_idx + 1) % self.local_tracks.len();
            if self.open_local() {
                self.show_hud(g);
            }
        }

        // Follow the car radio, so the banner shows what the player tuned to.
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
        self.close_local();
        self.resume_at = None;
        self.restore_locked_stations(g);
        self.clear_hud(g);
        self.playback = PlaybackState::Stopped;
    }

    /// Takes worn headphones off, or prepares an outfit with the next headphone item from the
    /// catalog. The caller applies a returned outfit (without holding the state borrowed: the
    /// game may report back at once) and passes the result to [`Phone::headphones_applied`].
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
        let worn: Vec<u32> = outfit.items(g).iter().map(|it| it.hash).filter(|h| self.headphone_hashes.binary_search(h).is_ok()).collect();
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
        // Most headphone items fit only some bodies: try them all.
        let added = (0..total).map(|a| (self.headphone_cursor + a) % total).find(|&i| outfit.add(g, Item { hash: self.headphone_hashes[i], variant: 0 }).is_ok());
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

    /// The game applied (or refused) the headphones from [`Phone::toggle_headphones`].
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
        assert_eq!(format_hud_banner(PlaybackState::Playing, "Vice City FM", false, true), "Vicefy | Playing: Vice City FM [Headphones]");
        assert_eq!(format_hud_banner(PlaybackState::Playing, "Vice City FM", true, false), "Vicefy | Playing: Vice City FM [Car Stereo]");
        assert!(format_hud_banner(PlaybackState::Paused(PauseReason::NoHeadphones), "x", false, false).contains("headphones/earbuds"));
        // The radio on foot without headphones is silent in the game: never "Playing" then.
        assert!(format_hud_banner_for(PlaybackState::Playing, "Vice City FM", false, false, true).contains("only through headphones"));
        assert_eq!(format_hud_banner_for(PlaybackState::Playing, "Vice City FM", false, true, true), "Vicefy | Playing: Vice City FM [Headphones]");
        assert_eq!(format_hud_banner_for(PlaybackState::Playing, "Vice City FM", true, false, true), "Vicefy | Playing: Vice City FM [Car Stereo]");
    }

    #[test]
    fn hold_without_open_track_just_marks_held() {
        let mut p = Phone::new();
        p.hold_audio();
        assert!(p.held);
        assert!(p.resume_at.is_none());
    }
}
