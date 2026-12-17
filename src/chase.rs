//! Chase soundtrack (formerly the Police Chase OST mod): your own MP3/WAV tracks play while you
//! have a wanted level and fade out when you escape. Optional heat-tier subfolders in the chase
//! folder pick tracks by wanted stars:
//! - `low\` (or `heat1\`, `heat2\`): 1-2 stars
//! - `mid\` (or `medium\`, `heat3\`): 3 stars
//! - `high\` (or `heat4\`, `heat5\`, `heat6\`): 4+ stars

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::files::{self, Track};
use crate::player::AudioOps;

/// The chase folder for new installs, relative to the game folder.
pub const DEFAULT_FOLDER: &str = "mods\\viper-vicefy\\chase";
/// The Police Chase OST mod's folder; installs that had it keep using it (see `prefs`).
pub const LEGACY_FOLDER: &str = "mods\\viper-police-chase-ost\\tracks";

pub const TICK_MS: u64 = 100;
const STATUS_POLL_MS: u64 = 500;
pub const MAX_FADE_MS: u64 = 15_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeatTier {
    General,
    Low,
    Mid,
    High,
}

impl HeatTier {
    pub fn from_wanted(wanted: u32) -> Self {
        match wanted {
            0 => Self::General,
            1..=2 => Self::Low,
            3 => Self::Mid,
            _ => Self::High,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::General => "all",
            Self::Low => "low",
            Self::Mid => "mid",
            Self::High => "high",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Playing { manual_test: bool, tier: HeatTier, last_status_check_ms: u64 },
    FadingOut { tier: HeatTier, started_ms: u64, start_volume: u8, last_applied_volume: u8 },
}

#[derive(Default)]
pub struct Library {
    pub display_dir: String,
    general: Vec<Track>,
    low: Vec<Track>,
    mid: Vec<Track>,
    high: Vec<Track>,
    /// Every track once (root and tier subfolders), for browsing and as the last fallback.
    pub all: Vec<Track>,
}

impl Library {
    pub fn total(&self) -> usize {
        self.all.len()
    }

    fn pool(&self, tier: HeatTier, use_tiers: bool) -> &[Track] {
        if use_tiers {
            let pool: &[Track] = match tier {
                HeatTier::Low => &self.low,
                HeatTier::Mid => &self.mid,
                HeatTier::High => &self.high,
                HeatTier::General => &self.general,
            };
            if !pool.is_empty() {
                return pool;
            }
        }
        if self.general.is_empty() {
            &self.all
        } else {
            &self.general
        }
    }

    fn has_tier(&self, tier: HeatTier) -> bool {
        match tier {
            HeatTier::Low => !self.low.is_empty(),
            HeatTier::Mid => !self.mid.is_empty(),
            HeatTier::High => !self.high.is_empty(),
            HeatTier::General => false,
        }
    }
}

pub struct Chase {
    // Settings (saved by `prefs`).
    pub enabled: bool,
    pub music_folder: String,
    pub volume: u8,
    pub fade_out_ms: u64,
    pub shuffle: bool,
    pub heat_tiers: bool,
    pub toasts: bool,

    pub library: Library,
    pub phase: Phase,
    pub current: Option<Track>,
    seq_cursor: usize,
    rng: u64,
    pub last_wanted: u32,
    empty_warned: bool,
    audio_warned: bool,
    /// Indices into `library.all` of the rows on the track list page.
    pub browse: Vec<usize>,
}

impl Chase {
    pub fn new() -> Self {
        Self {
            enabled: true,
            music_folder: DEFAULT_FOLDER.to_string(),
            volume: 80,
            fade_out_ms: 2500,
            shuffle: true,
            heat_tiers: true,
            toasts: true,
            library: Library::default(),
            phase: Phase::Idle,
            current: None,
            seq_cursor: 0,
            rng: 0x9E37_79B9_7F4A_7C15,
            last_wanted: 0,
            empty_warned: false,
            audio_warned: false,
            browse: Vec::new(),
        }
    }

    pub fn is_idle(&self) -> bool {
        self.phase == Phase::Idle
    }

    pub fn is_testing(&self) -> bool {
        matches!(self.phase, Phase::Playing { manual_test: true, .. })
    }

    fn next_rand(&mut self) -> u64 {
        let mut x = if self.rng == 0 { 0xD1B5_4A32_D192_ED03 } else { self.rng };
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    pub fn seed_rng(&mut self, seed: u64) {
        self.rng ^= seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_F0F0_0F0F;
        let _ = self.next_rand();
    }

    /// Rescans the chase folder and its tier subfolders. Returns the number of tracks.
    pub fn reload_library(&mut self) -> usize {
        let resolved = files::resolve_library_folder(
            &self.music_folder,
            DEFAULT_FOLDER,
            files::LibraryKind::Chase,
            files::same_folder(&self.music_folder, DEFAULT_FOLDER),
        );
        let dir = resolved.path;
        let scan = |subs: &[&str]| -> Vec<Track> { subs.iter().flat_map(|s| files::scan_audio_dir(&files::join_path(&dir, s))).collect() };
        let general = files::scan_audio_dir(&dir);
        let low = scan(files::CHASE_LOW_SUBS);
        let mid = scan(files::CHASE_MID_SUBS);
        let high = scan(files::CHASE_HIGH_SUBS);
        let mut all: Vec<Track> = Vec::new();
        for t in general.iter().chain(&low).chain(&mid).chain(&high) {
            if !all.iter().any(|e| e.path.eq_ignore_ascii_case(&t.path)) {
                all.push(t.clone());
            }
        }
        vlog!(
            "vicefy: chase soundtrack: {} track(s) in {} [{}] (root {}, low {}, mid {}, high {}; searched: {})",
            all.len(),
            dir,
            resolved.reason,
            general.len(),
            low.len(),
            mid.len(),
            high.len(),
            resolved.searched.join(" | "),
        );
        self.library = Library { display_dir: files::short_display_path(&dir, resolved.root.as_deref()), general, low, mid, high, all };
        self.empty_warned = false;
        self.library.total()
    }

    /// Whether the next tick will start chase music (so the phone player can step aside first).
    pub fn about_to_start(&self, wanted: u32) -> bool {
        self.enabled && wanted > 0 && self.is_idle() && !self.library.pool(HeatTier::from_wanted(wanted), self.heat_tiers).is_empty()
    }

    fn pick(&mut self, tier: HeatTier) -> Option<Track> {
        let r = if self.shuffle { self.next_rand() as usize } else { 0 };
        let pool = self.library.pool(tier, self.heat_tiers);
        match pool.len() {
            0 => None,
            1 => Some(pool[0].clone()),
            len if self.shuffle => {
                let mut i = r % len;
                if self.current.as_ref().is_some_and(|c| pool[i].path.eq_ignore_ascii_case(&c.path)) {
                    i = (i + 1) % len;
                }
                Some(pool[i].clone())
            }
            len => {
                let i = self.seq_cursor % len;
                let t = pool[i].clone();
                self.seq_cursor = i + 1;
                Some(t)
            }
        }
    }

    pub fn start_track(&mut self, now: u64, track: Track, tier: HeatTier, manual_test: bool, audio: &mut impl AudioOps, notify: &mut dyn FnMut(&str)) -> bool {
        if !audio.is_available() {
            if !self.audio_warned {
                self.audio_warned = true;
                notify("Vicefy: Windows audio (winmm.dll) is not available");
            }
            return false;
        }
        // Never two tracks at once, even when the wanted level changes quickly.
        audio.stop_and_close();
        match audio.play(&track.path, self.volume) {
            Ok(()) => {
                vlog!("vicefy: chase track \"{}\" ({}%, {} tier, test {manual_test})", track.title, self.volume, tier.label());
                if self.toasts {
                    notify(&format!("{}: {}", if manual_test { "Chase soundtrack (test)" } else { "Chase soundtrack" }, track.title));
                }
                self.current = Some(track);
                self.phase = Phase::Playing { manual_test, tier, last_status_check_ms: now };
                true
            }
            Err(code) => {
                vlog!("vicefy: can't play {} (MCI error {code})", track.path);
                self.stop_with(audio);
                false
            }
        }
    }

    pub fn play_next(&mut self, now: u64, tier: HeatTier, manual_test: bool, keep_same: bool, audio: &mut impl AudioOps, notify: &mut dyn FnMut(&str)) -> bool {
        let Some(track) = self.pick(tier) else {
            if !self.empty_warned {
                self.empty_warned = true;
                notify(&format!("Vicefy: no MP3/WAV chase tracks in {}", self.library.display_dir));
            }
            return false;
        };
        if keep_same && matches!(self.phase, Phase::Playing { .. }) && self.current.as_ref().is_some_and(|c| c.path.eq_ignore_ascii_case(&track.path)) {
            self.phase = Phase::Playing { manual_test, tier, last_status_check_ms: now };
            return true;
        }
        self.start_track(now, track, tier, manual_test, audio, notify)
    }

    /// Skips to another track: for the current wanted level, or a preview without one (or while
    /// the chase soundtrack is off).
    pub fn skip(&mut self, now: u64, audio: &mut impl AudioOps, notify: &mut dyn FnMut(&str)) -> bool {
        let test = self.is_testing() || self.last_wanted == 0 || !self.enabled;
        let tier = if test { HeatTier::General } else { HeatTier::from_wanted(self.last_wanted) };
        self.play_next(now, tier, test, false, audio, notify)
    }

    pub fn begin_fade_out(&mut self, now: u64, audio: &mut impl AudioOps) {
        if self.fade_out_ms == 0 || self.volume == 0 {
            self.stop_with(audio);
            return;
        }
        let (tier, start) = match self.phase {
            Phase::FadingOut { tier, last_applied_volume, .. } => (tier, last_applied_volume),
            Phase::Playing { tier, .. } => (tier, self.volume),
            Phase::Idle => return,
        };
        self.phase = Phase::FadingOut { tier, started_ms: now, start_volume: start, last_applied_volume: start };
    }

    pub fn stop_with(&mut self, audio: &mut impl AudioOps) {
        audio.stop_and_close();
        self.phase = Phase::Idle;
        self.current = None;
    }

    pub fn set_volume(&mut self, volume: u8, audio: &mut impl AudioOps) {
        self.volume = volume.min(100);
        if matches!(self.phase, Phase::Playing { .. }) {
            let _ = audio.set_volume(self.volume);
        }
    }

    pub fn tick(&mut self, now: u64, wanted: u32, audio: &mut impl AudioOps, notify: &mut dyn FnMut(&str)) {
        self.last_wanted = wanted;
        if !self.enabled && matches!(self.phase, Phase::Playing { manual_test: false, .. }) {
            self.begin_fade_out(now, audio);
        }
        match self.phase {
            Phase::Idle => {
                if self.enabled && wanted > 0 {
                    self.play_next(now, HeatTier::from_wanted(wanted), false, false, audio, notify);
                }
            }
            Phase::Playing { manual_test, tier, last_status_check_ms } => {
                if !manual_test && wanted == 0 {
                    // Escaped: fade out.
                    self.begin_fade_out(now, audio);
                    return;
                }
                if !manual_test && self.heat_tiers && wanted > 0 {
                    let new_tier = HeatTier::from_wanted(wanted);
                    if new_tier != tier && self.library.has_tier(new_tier) {
                        self.play_next(now, new_tier, false, true, audio, notify);
                        return;
                    }
                }
                if now.saturating_sub(last_status_check_ms) >= STATUS_POLL_MS {
                    if audio.is_playing() {
                        self.phase = Phase::Playing { manual_test, tier, last_status_check_ms: now };
                    } else {
                        let next = if manual_test { HeatTier::General } else { HeatTier::from_wanted(wanted) };
                        if !self.play_next(now, next, manual_test, false, audio, notify) {
                            self.stop_with(audio);
                        }
                    }
                }
            }
            Phase::FadingOut { tier, started_ms, start_volume, last_applied_volume } => {
                // Wanted again mid-fade: back to full volume, or a new tier's track.
                if self.enabled && wanted > 0 {
                    let new_tier = HeatTier::from_wanted(wanted);
                    if self.heat_tiers && new_tier != tier && self.library.has_tier(new_tier) {
                        self.play_next(now, new_tier, false, true, audio, notify);
                    } else {
                        let _ = audio.set_volume(self.volume);
                        self.phase = Phase::Playing { manual_test: false, tier: new_tier, last_status_check_ms: now };
                    }
                    return;
                }
                let elapsed = now.saturating_sub(started_ms);
                if elapsed >= self.fade_out_ms {
                    self.stop_with(audio);
                    return;
                }
                let target = (start_volume as u64 * (self.fade_out_ms - elapsed) / self.fade_out_ms) as u8;
                if target != last_applied_volume {
                    let _ = audio.set_volume(target);
                    self.phase = Phase::FadingOut { tier, started_ms, start_volume, last_applied_volume: target };
                }
            }
        }
    }

    /// `(label, detail)` for the status rows.
    pub fn status(&self) -> (String, String) {
        let n = self.library.total();
        match self.phase {
            Phase::Idle if !self.enabled => ("Off".to_string(), format!("{n} track{}", if n == 1 { "" } else { "s" })),
            Phase::Idle => (format!("Waiting for a wanted level ({n} track{})", if n == 1 { "" } else { "s" }), format!("Wanted: {}*", self.last_wanted)),
            Phase::Playing { manual_test, .. } => {
                let title = self.current.as_ref().map_or("Unknown", |t| t.title.as_str());
                (format!("{}: {title}", if manual_test { "Test" } else { "Playing" }), format!("{}%", self.volume))
            }
            Phase::FadingOut { last_applied_volume, .. } => ("Fading out...".to_string(), format!("{last_applied_volume}%")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Ev {
        Close,
        Play(String),
        Volume(u8),
    }

    #[derive(Default)]
    struct MockAudio {
        events: Vec<Ev>,
        active: Vec<String>,
        max_active: usize,
    }

    impl AudioOps for MockAudio {
        fn is_available(&self) -> bool {
            true
        }
        fn play(&mut self, path: &str, _volume_pct: u8) -> core::result::Result<(), u32> {
            self.events.push(Ev::Play(path.to_string()));
            self.active.push(path.to_string());
            self.max_active = self.max_active.max(self.active.len());
            Ok(())
        }
        fn stop_and_close(&mut self) {
            self.events.push(Ev::Close);
            self.active.clear();
        }
        fn set_volume(&mut self, v: u8) -> core::result::Result<(), u32> {
            self.events.push(Ev::Volume(v));
            Ok(())
        }
        fn is_playing(&mut self) -> bool {
            !self.active.is_empty()
        }
    }

    fn track(name: &str) -> Track {
        Track { path: format!("C:\\Music\\{name}.mp3"), title: name.to_string() }
    }

    fn tiered() -> Chase {
        let mut c = Chase::new();
        c.shuffle = false;
        c.fade_out_ms = 500;
        let low = vec![track("low_1"), track("low_2")];
        let mid = vec![track("mid_1"), track("mid_2")];
        let high = vec![track("high_1"), track("high_2")];
        let all = low.iter().chain(&mid).chain(&high).cloned().collect();
        c.library = Library { display_dir: "C:\\Music".to_string(), general: Vec::new(), low, mid, high, all };
        c
    }

    fn every_play_after_close(events: &[Ev]) {
        for (i, e) in events.iter().enumerate() {
            if matches!(e, Ev::Play(_)) {
                assert!(i > 0 && events[i - 1] == Ev::Close, "play at {i} not right after a close: {events:?}");
            }
        }
    }

    #[test]
    fn tiers_up_switch_tracks_without_overlap() {
        let (mut c, mut a, mut n) = (tiered(), MockAudio::default(), |_: &str| {});
        assert!(c.about_to_start(1));
        c.tick(100, 1, &mut a, &mut n);
        assert!(a.active[0].contains("low_"));
        c.tick(200, 2, &mut a, &mut n); // same tier: no restart
        assert_eq!(a.events.iter().filter(|e| matches!(e, Ev::Play(_))).count(), 1);
        c.tick(300, 3, &mut a, &mut n);
        assert!(a.active[0].contains("mid_"));
        c.tick(400, 5, &mut a, &mut n);
        assert!(a.active[0].contains("high_"));
        assert_eq!(a.max_active, 1);
        every_play_after_close(&a.events);
    }

    #[test]
    fn escape_fades_out_then_stops() {
        let (mut c, mut a, mut n) = (tiered(), MockAudio::default(), |_: &str| {});
        c.tick(100, 5, &mut a, &mut n);
        c.tick(200, 3, &mut a, &mut n);
        c.tick(300, 1, &mut a, &mut n);
        assert!(a.active[0].contains("low_"));
        c.tick(400, 0, &mut a, &mut n);
        assert!(matches!(c.phase, Phase::FadingOut { .. }));
        c.tick(650, 0, &mut a, &mut n);
        assert!(a.events.contains(&Ev::Volume(40)));
        c.tick(950, 0, &mut a, &mut n);
        assert_eq!(c.phase, Phase::Idle);
        assert!(c.current.is_none() && a.active.is_empty());
        every_play_after_close(&a.events);
    }

    #[test]
    fn rapid_wanted_changes_never_overlap() {
        let (mut c, mut a, mut n) = (tiered(), MockAudio::default(), |_: &str| {});
        c.fade_out_ms = 0;
        for (i, &stars) in [1, 3, 5, 2, 4, 1, 3, 6, 2, 0, 4, 1, 5, 0].iter().enumerate() {
            c.tick((i as u64 + 1) * 100, stars, &mut a, &mut n);
            assert!(a.active.len() <= 1);
        }
        assert_eq!(c.phase, Phase::Idle);
        assert!(a.active.is_empty());
        every_play_after_close(&a.events);
    }

    #[test]
    fn wanted_again_mid_fade_resumes_or_switches_tier() {
        let (mut c, mut a, mut n) = (tiered(), MockAudio::default(), |_: &str| {});
        c.tick(100, 3, &mut a, &mut n);
        let first = a.active[0].clone();
        c.tick(200, 0, &mut a, &mut n);
        c.tick(300, 3, &mut a, &mut n);
        assert!(matches!(c.phase, Phase::Playing { tier: HeatTier::Mid, .. }));
        assert_eq!(a.active[0], first);
        c.tick(400, 0, &mut a, &mut n);
        c.tick(500, 5, &mut a, &mut n);
        assert!(matches!(c.phase, Phase::Playing { tier: HeatTier::High, .. }));
        assert!(a.active[0].contains("high_"));
        assert_eq!(a.max_active, 1);
    }

    #[test]
    fn turning_off_fades_a_chase_track_but_not_a_test() {
        let (mut c, mut a, mut n) = (tiered(), MockAudio::default(), |_: &str| {});
        c.tick(100, 2, &mut a, &mut n);
        c.enabled = false;
        c.tick(200, 2, &mut a, &mut n);
        assert!(matches!(c.phase, Phase::FadingOut { .. }));
        c.tick(800, 2, &mut a, &mut n);
        assert_eq!(c.phase, Phase::Idle);
        assert!(!c.about_to_start(2));
        assert!(c.skip(900, &mut a, &mut n));
        assert!(c.is_testing());
        c.tick(1000, 0, &mut a, &mut n);
        assert!(c.is_testing());
    }
}
