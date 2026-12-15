//! Multi-station custom radio deck: subfolder stations, playlist/stream parsers,
//! true shuffle-without-repeats, and live continuous broadcast clocks.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::files::{self, Track};

/// Default folder for custom radio stations (each subfolder is one station).
pub const DEFAULT_STATIONS_FOLDER: &str = "mods\\viper-vicefy\\stations";
/// Maximum number of custom stations scanned simultaneously.
pub const MAX_CUSTOM_STATIONS: usize = 64;
/// Fallback track length (3.5 minutes) until the decoder probes a track's real duration.
pub const DEFAULT_TRACK_ESTIMATE_MS: u64 = 210_000;
/// Maximum plausible track duration accepted from metadata (12 hours).
const MAX_TRACK_DURATION_MS: u64 = 12 * 3_600 * 1000;

/// One discovered custom radio station.
#[derive(Clone, Debug)]
pub struct CustomStation {
    pub name: String,
    pub folder: String,
    pub tracks: Vec<Track>,
    /// Probed or estimated duration in milliseconds for each track (`0` for live HTTP streams).
    pub durations_ms: Vec<u64>,
    /// Fisher-Yates shuffled index order for repeat-free playback.
    pub shuffle_order: Vec<usize>,
    /// Next position inside `shuffle_order` (or linear `tracks` when shuffle is off).
    pub shuffle_cursor: usize,
    /// Virtual broadcast clock seed offset so stations do not all start at `0:00` together.
    pub clock_offset_ms: u64,
    /// Last active track index & position (used when `Live Radio Clock` is OFF).
    pub last_track_idx: usize,
    pub last_pos_ms: u64,
}

impl CustomStation {
    pub fn new(name: String, folder: String, tracks: Vec<Track>, seed: u64) -> Self {
        let len = tracks.len();
        let durations_ms: Vec<u64> = tracks
            .iter()
            .map(|t| if t.is_url() { 0 } else { DEFAULT_TRACK_ESTIMATE_MS })
            .collect();
        let mut rng = mix_seed(seed, &name);
        let mut shuffle_order: Vec<usize> = (0..len).collect();
        fisher_yates(&mut shuffle_order, &mut rng);
        // Spread each station across a 2-hour virtual offset so tuning between stations
        // lands at distinct natural points in their playlists.
        let clock_offset_ms = xorshift64(&mut rng) % (2 * 3_600 * 1000);
        Self {
            name,
            folder,
            tracks,
            durations_ms,
            shuffle_order,
            shuffle_cursor: 0,
            clock_offset_ms,
            last_track_idx: 0,
            last_pos_ms: 0,
        }
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    pub fn stream_count(&self) -> usize {
        self.tracks.iter().filter(|t| t.is_url()).count()
    }

    pub fn is_all_streams(&self) -> bool {
        !self.tracks.is_empty() && self.tracks.iter().all(|t| t.is_url())
    }

    /// Updates a local track's duration once the audio backend probes its real length.
    pub fn record_duration(&mut self, track_idx: usize, duration_ms: u64) {
        if track_idx < self.durations_ms.len()
            && !self.tracks[track_idx].is_url()
            && duration_ms >= 1_000
            && duration_ms <= MAX_TRACK_DURATION_MS
        {
            self.durations_ms[track_idx] = duration_ms;
        }
    }

    /// Computes where this station is right now on its continuous live broadcast clock.
    ///
    /// Returns `(track_idx, seek_ms)`. Live URL streams always return `seek_ms = 0`.
    pub fn live_clock_position(&self, now_ms: u64, shuffle: bool) -> Option<(usize, u64)> {
        let len = self.tracks.len();
        if len == 0 {
            return None;
        }
        if self.is_all_streams() {
            let idx = self.last_track_idx.min(len - 1);
            return Some((idx, 0));
        }

        let order_idx = |slot: usize| -> usize {
            if shuffle && self.shuffle_order.len() == len {
                self.shuffle_order[slot]
            } else {
                slot
            }
        };

        let mut total_ms: u64 = 0;
        for slot in 0..len {
            let idx = order_idx(slot);
            let dur = self.effective_slot_duration_ms(idx);
            total_ms = total_ms.saturating_add(dur);
        }
        if total_ms == 0 {
            return Some((order_idx(0), 0));
        }

        let mut offset = now_ms.wrapping_add(self.clock_offset_ms) % total_ms;
        for slot in 0..len {
            let idx = order_idx(slot);
            let dur = self.effective_slot_duration_ms(idx);
            if offset < dur {
                let seek = if self.tracks[idx].is_url() { 0 } else { offset };
                return Some((idx, seek));
            }
            offset -= dur;
        }
        let first = order_idx(0);
        Some((first, 0))
    }

    /// Returns the track & position to start playing when tuning into this station.
    pub fn tune_position(&mut self, now_ms: u64, live_clock: bool, shuffle: bool) -> Option<(usize, u64)> {
        if self.tracks.is_empty() {
            return None;
        }
        if live_clock {
            let (idx, pos) = self.live_clock_position(now_ms, shuffle)?;
            self.sync_cursor_to_track(idx, shuffle);
            self.last_track_idx = idx;
            self.last_pos_ms = pos;
            return Some((idx, pos));
        }
        let idx = self.last_track_idx.min(self.tracks.len() - 1);
        let pos = if self.tracks[idx].is_url() { 0 } else { self.last_pos_ms };
        self.sync_cursor_to_track(idx, shuffle);
        Some((idx, pos))
    }

    /// Advances to the next track using Fisher-Yates shuffle-without-repeats (when `shuffle`)
    /// or sequential order (when `!shuffle`). Never repeats a track within a full pass and
    /// avoids immediate back-to-back repeats across reshuffle boundaries.
    pub fn next_track(&mut self, rng: &mut u64, shuffle: bool) -> Option<usize> {
        let len = self.tracks.len();
        if len == 0 {
            return None;
        }
        if len == 1 {
            self.last_track_idx = 0;
            self.last_pos_ms = 0;
            return Some(0);
        }

        let idx = if shuffle {
            if self.shuffle_order.len() != len {
                self.shuffle_order = (0..len).collect();
                fisher_yates(&mut self.shuffle_order, rng);
                self.shuffle_cursor = 0;
            }
            let prev_track = self.last_track_idx;
            self.shuffle_cursor += 1;
            if self.shuffle_cursor >= len {
                // Full cycle completed: reshuffle cleanly without back-to-back repeat.
                fisher_yates(&mut self.shuffle_order, rng);
                if self.shuffle_order[0] == prev_track {
                    self.shuffle_order.swap(0, 1);
                }
                self.shuffle_cursor = 0;
            }
            self.shuffle_order[self.shuffle_cursor]
        } else {
            let next = (self.last_track_idx + 1) % len;
            self.shuffle_cursor = next;
            next
        };

        self.last_track_idx = idx;
        self.last_pos_ms = 0;
        Some(idx)
    }

    /// Steps backward one track in the active order.
    pub fn prev_track(&mut self, shuffle: bool) -> Option<usize> {
        let len = self.tracks.len();
        if len == 0 {
            return None;
        }
        let idx = if shuffle && self.shuffle_order.len() == len {
            self.shuffle_cursor = if self.shuffle_cursor == 0 {
                len - 1
            } else {
                self.shuffle_cursor - 1
            };
            self.shuffle_order[self.shuffle_cursor]
        } else {
            let prev = if self.last_track_idx == 0 {
                len - 1
            } else {
                self.last_track_idx - 1
            };
            self.shuffle_cursor = prev;
            prev
        };
        self.last_track_idx = idx;
        self.last_pos_ms = 0;
        Some(idx)
    }

    /// Selects a specific track index (e.g., from the station track browser).
    pub fn select_track(&mut self, idx: usize, shuffle: bool) -> Option<usize> {
        if idx >= self.tracks.len() {
            return None;
        }
        self.last_track_idx = idx;
        self.last_pos_ms = 0;
        self.sync_cursor_to_track(idx, shuffle);
        Some(idx)
    }

    fn effective_slot_duration_ms(&self, idx: usize) -> u64 {
        let raw = self.durations_ms.get(idx).copied().unwrap_or(0);
        if raw > 0 { raw } else { DEFAULT_TRACK_ESTIMATE_MS }
    }

    fn sync_cursor_to_track(&mut self, idx: usize, shuffle: bool) {
        if shuffle {
            if let Some(pos) = self.shuffle_order.iter().position(|&x| x == idx) {
                self.shuffle_cursor = pos;
            }
        } else {
            self.shuffle_cursor = idx;
        }
    }
}

/// Parses `.m3u` / `.m3u8` playlist contents into tracks (local audio files and HTTP/HTTPS URLs).
pub fn parse_m3u(text: &str, base_dir: &str) -> Vec<Track> {
    let mut out = Vec::new();
    let mut pending_title: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "#EXTINF:") {
            if let Some((_, title)) = rest.split_once(',') {
                let t = title.trim();
                if !t.is_empty() {
                    pending_title = Some(t.to_string());
                }
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(track) = resolve_playlist_entry(line, base_dir, pending_title.take()) {
            push_unique(&mut out, track);
        }
    }
    out
}

/// Parses `.pls` playlist contents (`File1=...`, `Title1=...`) in numeric entry order.
pub fn parse_pls(text: &str, base_dir: &str) -> Vec<Track> {
    let mut files_map: Vec<(u32, String)> = Vec::new();
    let mut titles_map: Vec<(u32, String)> = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        if let Some(num) = strip_prefix_ignore_ascii_case(key, "File").and_then(|n| n.parse::<u32>().ok()) {
            files_map.push((num, val.to_string()));
        } else if let Some(num) = strip_prefix_ignore_ascii_case(key, "Title").and_then(|n| n.parse::<u32>().ok()) {
            titles_map.push((num, val.to_string()));
        }
    }

    files_map.sort_by_key(|(n, _)| *n);
    let mut out = Vec::new();
    for (num, target) in files_map {
        let title = titles_map
            .iter()
            .find(|(tn, _)| *tn == num)
            .map(|(_, t)| t.clone());
        if let Some(track) = resolve_playlist_entry(&target, base_dir, title) {
            push_unique(&mut out, track);
        }
    }
    out
}

/// Parses `stream.txt`: one stream URL per line (`https://...` or `Custom Title | https://...`).
pub fn parse_stream_txt(text: &str) -> Vec<Track> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") || line.starts_with(';') {
            continue;
        }
        let (custom_title, url_part) = if let Some((left, right)) = line.split_once('|') {
            let r = right.trim();
            if files::is_http_url(r) {
                let l = left.trim();
                (if l.is_empty() { None } else { Some(l.to_string()) }, r)
            } else {
                (None, line)
            }
        } else {
            (None, line)
        };
        if files::is_http_url(url_part) {
            let title = custom_title.unwrap_or_else(|| files::title_from_url(url_part));
            push_unique(&mut out, Track { path: url_part.to_string(), title });
        }
    }
    out
}

/// Scans `stations_dir` (and legacy subfolders in `music_dir`, plus loose root files in `music_dir`)
/// to build up to [`MAX_CUSTOM_STATIONS`] custom radio stations.
pub fn scan_custom_stations(stations_dir: &str, music_dir: &str, seed: u64) -> Vec<CustomStation> {
    let mut stations: Vec<CustomStation> = Vec::new();

    // 1. Primary custom stations folder: `mods\viper-vicefy\stations\<Station Name>\`
    for (name, full) in files::list_subdirs(stations_dir) {
        if stations.len() >= MAX_CUSTOM_STATIONS {
            break;
        }
        let tracks = collect_station_tracks(&full);
        if !tracks.is_empty() {
            stations.push(CustomStation::new(name, full, tracks, seed));
        }
    }

    // 2. Legacy custom station subfolders under `mods\viper-vicefy\music\<Station Name>\`
    for (name, full) in files::list_subdirs(music_dir) {
        if stations.len() >= MAX_CUSTOM_STATIONS {
            break;
        }
        if stations.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let tracks = collect_station_tracks(&full);
        if !tracks.is_empty() {
            stations.push(CustomStation::new(name, full, tracks, seed));
        }
    }

    // 3. Loose files + playlists/streams directly inside `music_dir` -> "My Music" station
    if stations.len() < MAX_CUSTOM_STATIONS && !stations.iter().any(|s| s.name.eq_ignore_ascii_case("My Music")) {
        let loose = collect_shallow_tracks(music_dir);
        if !loose.is_empty() {
            stations.push(CustomStation::new("My Music".to_string(), music_dir.to_string(), loose, seed));
        }
    }

    stations.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    stations
}

/// Collects all recursive audio files + `.m3u`/`.m3u8`/`.pls` + `stream.txt` entries in a station folder.
pub fn collect_station_tracks(dir: &str) -> Vec<Track> {
    let scanned = files::scan_tree_recursive(dir);
    let mut out = Vec::new();
    for t in scanned.audio_tracks {
        push_unique(&mut out, t);
    }
    for p in scanned.playlist_files {
        let parent = parent_dir(&p).unwrap_or(dir);
        if let Some(text) = files::read_text_file(&p, files::MAX_TEXT_FILE_BYTES) {
            let parsed = if p.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pls")) {
                parse_pls(&text, parent)
            } else {
                parse_m3u(&text, parent)
            };
            for t in parsed {
                push_unique(&mut out, t);
            }
        }
    }
    for s in scanned.stream_files {
        if let Some(text) = files::read_text_file(&s, files::MAX_TEXT_FILE_BYTES) {
            for t in parse_stream_txt(&text) {
                push_unique(&mut out, t);
            }
        }
    }
    out
}

/// Collects only top-level audio files + playlists/streams inside `dir` (not subfolders).
pub fn collect_shallow_tracks(dir: &str) -> Vec<Track> {
    let clean = files::trim_slashes(dir);
    if clean.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for e in files::list_entries(clean) {
        if e.is_dir || e.name.starts_with('.') {
            continue;
        }
        let full = files::join_path(clean, &e.name);
        if files::is_supported_audio_file(&e.name) {
            push_unique(&mut out, Track { path: full, title: files::title_from_filename(&e.name) });
        } else if files::is_playlist_file(&e.name) {
            if let Some(text) = files::read_text_file(&full, files::MAX_TEXT_FILE_BYTES) {
                let parsed = if e.name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pls")) {
                    parse_pls(&text, clean)
                } else {
                    parse_m3u(&text, clean)
                };
                for t in parsed {
                    push_unique(&mut out, t);
                }
            }
        } else if files::is_stream_list_file(&e.name) {
            if let Some(text) = files::read_text_file(&full, files::MAX_TEXT_FILE_BYTES) {
                for t in parse_stream_txt(&text) {
                    push_unique(&mut out, t);
                }
            }
        }
    }
    out
}

fn resolve_playlist_entry(entry: &str, base_dir: &str, title: Option<String>) -> Option<Track> {
    let clean = entry.trim().trim_matches('"');
    if clean.is_empty() || clean.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    if files::is_http_url(clean) {
        let label = title.unwrap_or_else(|| files::title_from_url(clean));
        return Some(Track { path: clean.to_string(), title: label });
    }
    let normalized = clean.replace('/', "\\");
    let full = if files::is_absolute_path(&normalized) {
        normalized
    } else {
        files::join_path(base_dir, &normalized)
    };
    if !files::is_supported_audio_file(&full) {
        return None;
    }
    let label = title.unwrap_or_else(|| files::title_from_filename(&full));
    Some(Track { path: full, title: label })
}

fn push_unique(out: &mut Vec<Track>, track: Track) {
    if !out.iter().any(|e| e.path.eq_ignore_ascii_case(&track.path)) {
        out.push(track);
    }
}

fn parent_dir(path: &str) -> Option<&str> {
    path.rsplit_once(['\\', '/']).map(|(p, _)| p)
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

pub fn xorshift64(state: &mut u64) -> u64 {
    let mut x = if *state == 0 { 0xD1B5_4A32_D192_ED03 } else { *state };
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn mix_seed(seed: u64, name: &str) -> u64 {
    let mut h = seed ^ 0x9E37_79B9_7F4A_7C15;
    for &b in name.as_bytes() {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x1000_0000_01B3);
    }
    if h == 0 { 0xA5A5_5A5A_1234_5678 } else { h }
}

fn fisher_yates(slice: &mut [usize], rng: &mut u64) {
    let n = slice.len();
    if n <= 1 {
        return;
    }
    for i in (1..n).rev() {
        let j = (xorshift64(rng) as usize) % (i + 1);
        slice.swap(i, j);
    }
}

/// Formats a compact summary of a station for menus: e.g. `12 tracks` or `2 streams`.
pub fn station_detail(s: &CustomStation) -> String {
    let total = s.track_count();
    let streams = s.stream_count();
    if streams == 0 {
        format!("{total} track{}", if total == 1 { "" } else { "s" })
    } else if streams == total {
        format!("{streams} stream{}", if streams == 1 { "" } else { "s" })
    } else {
        let local = total - streams;
        format!("{local} local, {streams} stream{}", if streams == 1 { "" } else { "s" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn mk_tracks(n: usize) -> Vec<Track> {
        (0..n)
            .map(|i| Track {
                path: format!("C:\\Stations\\Synth\\track_{i}.mp3"),
                title: format!("Track {i}"),
            })
            .collect()
    }

    #[test]
    fn shuffle_without_repeats_covers_every_track_before_repeating() {
        let mut st = CustomStation::new("Nightwave".into(), "C:\\Stations\\Nightwave".into(), mk_tracks(6), 42);
        let mut rng = 0x1234_5678_9ABC_DEF0u64;
        // Start from cursor 0: first track is shuffle_order[0].
        st.last_track_idx = st.shuffle_order[0];
        st.shuffle_cursor = 0;

        let mut seen = vec![st.last_track_idx];
        for _ in 1..6 {
            let idx = st.next_track(&mut rng, true).unwrap();
            assert!(!seen.contains(&idx), "duplicate within first pass: {idx} in {seen:?}");
            seen.push(idx);
        }
        assert_eq!(seen.len(), 6);

        // Crossing into pass 2 must not immediately repeat the last track of pass 1.
        let last_of_pass1 = *seen.last().unwrap();
        let first_of_pass2 = st.next_track(&mut rng, true).unwrap();
        assert_ne!(first_of_pass2, last_of_pass1, "back-to-back repeat across reshuffle boundary");
    }

    #[test]
    fn live_clock_advances_continuously_and_wraps() {
        let mut st = CustomStation::new("Vice FM".into(), "C:\\Stations\\Vice FM".into(), mk_tracks(3), 7);
        st.clock_offset_ms = 0;
        st.durations_ms = vec![10_000, 20_000, 30_000]; // total cycle = 60_000 ms

        assert_eq!(st.live_clock_position(0, false), Some((0, 0)));
        assert_eq!(st.live_clock_position(4_500, false), Some((0, 4_500)));
        assert_eq!(st.live_clock_position(10_000, false), Some((1, 0)));
        assert_eq!(st.live_clock_position(25_000, false), Some((1, 15_000)));
        assert_eq!(st.live_clock_position(30_000, false), Some((2, 0)));
        assert_eq!(st.live_clock_position(59_999, false), Some((2, 29_999)));
        // Wrap around at 60_000 ms -> back to track 0 at 5_000 ms.
        assert_eq!(st.live_clock_position(65_000, false), Some((0, 5_000)));
    }

    #[test]
    fn live_clock_never_seeks_stream_urls() {
        let tracks = vec![Track {
            path: "https://ice.example.com/vice.mp3".into(),
            title: "Vice Stream".into(),
        }];
        let st = CustomStation::new("Net Radio".into(), "C:\\Stations\\Net".into(), tracks, 99);
        assert_eq!(st.live_clock_position(987_654, true), Some((0, 0)));
    }

    #[test]
    fn parse_m3u_handles_extinf_relative_paths_and_streams() {
        let m3u = "\u{FEFF}#EXTM3U\n\
            #EXTINF:215,Outrun Sunset\n\
            sub/outrun.flac\n\
            #EXTINF:-1,Leonida Live FM\n\
            https://stream.example.org/leonida.mp3\n\
            C:\\Absolute\\classic.ogg\n\
            ignored.txt\n";
        let tracks = parse_m3u(m3u, "C:\\Game\\mods\\viper-vicefy\\stations\\Synth");
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].title, "Outrun Sunset");
        assert_eq!(tracks[0].path, "C:\\Game\\mods\\viper-vicefy\\stations\\Synth\\sub\\outrun.flac");
        assert_eq!(tracks[1].title, "Leonida Live FM");
        assert!(tracks[1].is_url());
        assert_eq!(tracks[2].path, "C:\\Absolute\\classic.ogg");
        assert_eq!(tracks[2].title, "classic");
    }

    #[test]
    fn parse_pls_sorts_by_entry_index() {
        let pls = "[playlist]\n\
            File2=https://radio.example.com/two.mp3\n\
            Title2=Channel Two\n\
            File1=local_one.m4a\n\
            Title1=Channel One\n\
            NumberOfEntries=2\n";
        let tracks = parse_pls(pls, "C:\\Stations\\Mix");
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "Channel One");
        assert_eq!(tracks[0].path, "C:\\Stations\\Mix\\local_one.m4a");
        assert_eq!(tracks[1].title, "Channel Two");
        assert_eq!(tracks[1].path, "https://radio.example.com/two.mp3");
    }

    #[test]
    fn parse_stream_txt_supports_comments_and_titles() {
        let txt = "# Custom internet radio streams\n\
            Synthwave 24/7 | https://ice.example.com/synth\n\
            // disabled line\n\
            http://192.168.1.50:8096/audio/stream.mp3\n\
            not-a-url\n";
        let tracks = parse_stream_txt(txt);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "Synthwave 24/7");
        assert_eq!(tracks[0].path, "https://ice.example.com/synth");
        assert_eq!(tracks[1].title, "stream");
        assert!(tracks[1].is_url());
    }
}
