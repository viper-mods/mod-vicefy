//! Audio file discovery, recursive folder scanning, text reading, and path helpers.
//!
//! Used by the phone music player, the multi-station custom radio deck, and the chase soundtrack.
//! Everything runs through `viper_rt::sys` (no static Windows imports).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[cfg(not(test))]
use viper_rt::sys::{self, WidePath};

/// Maximum recursion depth when scanning a station folder tree.
pub const MAX_SCAN_DEPTH: usize = 6;
/// Safety cap on tracks returned from one recursive folder scan.
pub const MAX_SCAN_TRACKS: usize = 2048;
/// Maximum playlist/stream file size to read (256 KiB).
pub const MAX_TEXT_FILE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    /// Full local path or `http://` / `https://` stream URL.
    pub path: String,
    pub title: String,
}

impl Track {
    /// Whether this track points to a live HTTP/HTTPS stream URL rather than a local file.
    pub fn is_url(&self) -> bool {
        is_http_url(&self.path)
    }
}

/// Whether `s` begins with `http://` or `https://` (ASCII case-insensitive).
pub fn is_http_url(s: &str) -> bool {
    let t = s.trim();
    t.len() > 8
        && (t.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
            || t.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")))
        && !t.contains('"')
        && !t.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// Whether `name` has an audio extension Vicefy decodes (`.mp3`, `.wav`, `.flac`, `.ogg`, `.m4a`).
pub fn is_supported_audio_file(name: &str) -> bool {
    if name.contains('"') || name.bytes().any(|b| b < 0x20) {
        return false;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("mp3")
        || ext.eq_ignore_ascii_case("wav")
        || ext.eq_ignore_ascii_case("flac")
        || ext.eq_ignore_ascii_case("ogg")
        || ext.eq_ignore_ascii_case("m4a")
}

/// Whether `name` is a playlist file (`.m3u`, `.m3u8`, `.pls`).
pub fn is_playlist_file(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("m3u")
        || ext.eq_ignore_ascii_case("m3u8")
        || ext.eq_ignore_ascii_case("pls")
}

/// Whether `name` is a `stream.txt` URL list file.
pub fn is_stream_list_file(name: &str) -> bool {
    name.eq_ignore_ascii_case("stream.txt")
}

/// Strips the extension and tidies underscores for display.
pub fn title_from_filename(name: &str) -> String {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
    let clean: String = stem
        .chars()
        .map(|c| if c == '_' { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string();
    if clean.is_empty() {
        base.to_string()
    } else {
        clean
    }
}

/// Derives a readable station/stream title from a stream URL.
pub fn title_from_url(url: &str) -> String {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("HTTPS://"))
        .or_else(|| url.trim().strip_prefix("http://"))
        .or_else(|| url.trim().strip_prefix("HTTP://"))
        .unwrap_or(url.trim());
    let no_query = rest.split(['?', '#']).next().unwrap_or(rest).trim_end_matches('/');
    if let Some((host, path)) = no_query.split_once('/') {
        let leaf = path.rsplit('/').next().unwrap_or("").trim();
        if !leaf.is_empty() {
            let clean = title_from_filename(leaf);
            if !clean.is_empty() {
                return clean;
            }
        }
        if !host.is_empty() {
            return host.to_string();
        }
    }
    if no_query.is_empty() {
        "Live Stream".to_string()
    } else {
        no_query.to_string()
    }
}

pub fn trim_slashes(s: &str) -> &str {
    s.trim().trim_end_matches(['\\', '/'])
}

pub fn join_path(base: &str, child: &str) -> String {
    let base = trim_slashes(base);
    let child = child.trim().trim_start_matches(['\\', '/']).replace('/', "\\");
    if base.is_empty() {
        child
    } else if child.is_empty() {
        base.to_string()
    } else {
        format!("{base}\\{child}")
    }
}

pub fn is_absolute_path(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || path.starts_with("\\\\")
        || path.starts_with("//")
}

/// Resolves a configured path (blank -> `default_rel`; relative -> under `game_dir`).
pub fn resolve_folder(configured: &str, default_rel: &str, game_dir: Option<&str>) -> String {
    let raw = configured.trim().trim_matches('"');
    let chosen = if raw.is_empty() { default_rel } else { raw };
    let normalized = trim_slashes(chosen).replace('/', "\\");
    if is_absolute_path(&normalized) {
        return normalized;
    }
    match game_dir {
        Some(base) if !base.is_empty() => join_path(base, &normalized),
        _ => normalized,
    }
}

pub fn same_folder(a: &str, b: &str) -> bool {
    trim_slashes(a).replace('/', "\\").eq_ignore_ascii_case(&trim_slashes(b).replace('/', "\\"))
}

/// Shortens a resolved path to relative to `game_dir` for the menu when it sits under it.
pub fn short_display_path(resolved: &str, game_dir: Option<&str>) -> String {
    if let Some(base) = game_dir {
        let base = trim_slashes(base);
        if !base.is_empty() && resolved.len() > base.len() + 1 {
            let (head, tail) = resolved.split_at(base.len());
            if head.eq_ignore_ascii_case(base) && (tail.starts_with('\\') || tail.starts_with('/')) {
                return tail[1..].to_string();
            }
        }
    }
    resolved.to_string()
}

/// Directory containing the game binary, or `None` outside the game.
#[cfg(not(test))]
pub fn resolve_game_dir() -> Option<String> {
    let mut dir = viper::files::game_folder();
    while dir.ends_with('\\') || dir.ends_with('/') {
        dir.pop();
    }
    if dir.is_empty() { None } else { Some(dir) }
}

#[cfg(test)]
pub fn resolve_game_dir() -> Option<String> {
    None
}

/// Creates `dir` and any missing parent directories (best effort).
#[cfg(not(test))]
pub fn ensure_dir_all(dir: &str) {
    let clean = trim_slashes(dir).replace('/', "\\");
    if clean.is_empty() {
        return;
    }
    let bytes = clean.as_bytes();
    let start = if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        3
    } else {
        0
    };
    let mut i = start;
    while i <= clean.len() {
        if i == clean.len() || bytes[i] == b'\\' {
            let prefix = &clean[..i];
            if !prefix.is_empty() {
                let wp = WidePath::join(&[], prefix);
                if !sys::is_dir(&wp) {
                    let _ = sys::create_dir(&wp);
                }
            }
        }
        i += 1;
    }
}

#[cfg(test)]
pub fn ensure_dir_all(_dir: &str) {}

/// Directory listing entry (name + whether it is a subdirectory).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub is_dir: bool,
}

/// Lists immediate entries of `dir` (excluding `.` and `..`), sorted case-insensitively.
#[cfg(not(test))]
pub fn list_entries(dir: &str) -> Vec<FsEntry> {
    let clean = trim_slashes(dir);
    if clean.is_empty() {
        return Vec::new();
    }
    let wp = WidePath::join(&[], clean);
    let Some(entries) = sys::list_dir(&wp) else {
        return Vec::new();
    };
    let mut out: Vec<FsEntry> = entries
        .into_iter()
        .map(|e| FsEntry { name: e.name, is_dir: e.is_dir })
        .collect();
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

#[cfg(test)]
pub fn list_entries(_dir: &str) -> Vec<FsEntry> {
    Vec::new()
}

/// Reads a UTF-8 text file up to `max_bytes`.
#[cfg(not(test))]
pub fn read_text_file(path: &str, max_bytes: usize) -> Option<String> {
    let clean = path.trim().trim_matches('"');
    if clean.is_empty() {
        return None;
    }
    let wp = WidePath::join(&[], clean);
    let bytes = sys::read_file(&wp, max_bytes)?;
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
pub fn read_text_file(_path: &str, _max_bytes: usize) -> Option<String> {
    None
}

/// Returns all immediate subdirectories `(folder_name, full_path)` inside `dir`.
pub fn list_subdirs(dir: &str) -> Vec<(String, String)> {
    list_entries(dir)
        .into_iter()
        .filter(|e| e.is_dir && !e.name.starts_with('.'))
        .map(|e| {
            let full = join_path(dir, &e.name);
            (e.name, full)
        })
        .collect()
}

/// Scans `dir` (non-recursively) for supported audio tracks, sorted alphabetically.
pub fn scan_audio_dir(dir: &str) -> Vec<Track> {
    let clean = trim_slashes(dir);
    if clean.is_empty() {
        return Vec::new();
    }
    let mut tracks: Vec<Track> = list_entries(clean)
        .into_iter()
        .filter(|e| !e.is_dir && is_supported_audio_file(&e.name))
        .map(|e| Track {
            path: join_path(clean, &e.name),
            title: title_from_filename(&e.name),
        })
        .collect();
    tracks.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
    tracks
}

/// Recursively collects audio tracks, playlist files, and `stream.txt` files under `dir`.
pub struct ScannedTree {
    pub audio_tracks: Vec<Track>,
    pub playlist_files: Vec<String>,
    pub stream_files: Vec<String>,
}

pub fn scan_tree_recursive(dir: &str) -> ScannedTree {
    let mut out = ScannedTree {
        audio_tracks: Vec::new(),
        playlist_files: Vec::new(),
        stream_files: Vec::new(),
    };
    fn walk(dir: &str, depth: usize, out: &mut ScannedTree) {
        if depth > MAX_SCAN_DEPTH || out.audio_tracks.len() >= MAX_SCAN_TRACKS {
            return;
        }
        let entries = list_entries(dir);
        for e in entries {
            if e.name.starts_with('.') {
                continue;
            }
            let full = join_path(dir, &e.name);
            if e.is_dir {
                walk(&full, depth + 1, out);
            } else if is_supported_audio_file(&e.name) {
                if out.audio_tracks.len() < MAX_SCAN_TRACKS {
                    out.audio_tracks.push(Track {
                        path: full,
                        title: title_from_filename(&e.name),
                    });
                }
            } else if is_playlist_file(&e.name) {
                out.playlist_files.push(full);
            } else if is_stream_list_file(&e.name) {
                out.stream_files.push(full);
            }
        }
    }
    let clean = trim_slashes(dir);
    if !clean.is_empty() {
        walk(clean, 0, &mut out);
    }
    out.audio_tracks
        .sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
    out
}

/// Whether `dir` exists on disk.
#[cfg(not(test))]
pub fn folder_exists(dir: &str) -> bool {
    let clean = trim_slashes(dir);
    !clean.is_empty() && sys::is_dir(&WidePath::join(&[], clean))
}

#[cfg(test)]
pub fn folder_exists(_dir: &str) -> bool {
    false
}

/// Normalizes a directory path (trimmed, backslashes, no trailing slash).
pub fn normalize_dir(s: &str) -> String {
    trim_slashes(s).replace('/', "\\")
}

/// Alias for [`folder_exists`].
pub fn dir_exists(dir: &str) -> bool {
    folder_exists(dir)
}

/// Whether a regular file exists at `path`.
#[cfg(not(test))]
pub fn file_exists(path: &str) -> bool {
    let clean = path.trim().trim_matches('"');
    if clean.is_empty() {
        return false;
    }
    let wp = WidePath::join(&[], clean);
    sys::file_attributes(&wp).is_some() && !sys::is_dir(&wp)
}

#[cfg(test)]
pub fn file_exists(_path: &str) -> bool {
    false
}

/// Reads a UTF-8 text file (up to 256 KiB).
pub fn read_text(path: &str) -> Option<String> {
    read_text_file(path, MAX_TEXT_FILE_BYTES)
}

/// Atomically writes a UTF-8 text file.
#[cfg(not(test))]
pub fn write_text(path: &str, text: &str) -> bool {
    let clean = path.trim().trim_matches('"');
    if clean.is_empty() {
        return false;
    }
    let wp = WidePath::join(&[], clean);
    sys::write_file_atomic(&wp, text.as_bytes())
}

#[cfg(test)]
pub fn write_text(_path: &str, _text: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_extension_filter_accepts_all_formats() {
        assert!(is_supported_audio_file("song.mp3"));
        assert!(is_supported_audio_file("SONG.WAV"));
        assert!(is_supported_audio_file("album_track.flac"));
        assert!(is_supported_audio_file("radio_cut.OGG"));
        assert!(is_supported_audio_file("vice_city.m4a"));
        assert!(!is_supported_audio_file("readme.txt"));
        assert!(!is_supported_audio_file("bad\"name.mp3"));
        assert!(!is_supported_audio_file("playlist.m3u"));
        assert!(is_playlist_file("mix.m3u"));
        assert!(is_playlist_file("mix.M3U8"));
        assert!(is_playlist_file("station.pls"));
        assert!(is_stream_list_file("STREAM.TXT"));
    }

    #[test]
    fn http_url_detection_and_titles() {
        assert!(is_http_url("http://radio.example.com:8000/live.mp3"));
        assert!(is_http_url("HTTPS://stream.example.org/synthwave"));
        assert!(!is_http_url("C:\\Music\\track.mp3"));
        assert!(!is_http_url("http://bad\"url.com/x"));
        assert_eq!(title_from_url("https://ice.example.com/vice_nights.mp3?token=1"), "vice nights");
        assert_eq!(title_from_url("http://radio.example.com:8000/"), "radio.example.com:8000");
    }

    #[test]
    fn title_cleanup_strips_ext_and_underscores() {
        assert_eq!(title_from_filename("01_night_drive.flac"), "01 night drive");
        assert_eq!(title_from_filename("C:\\Music\\ocean_beach.ogg"), "ocean beach");
    }

    #[test]
    fn resolve_and_shorten_paths() {
        let g = Some("C:\\Games\\GTA6");
        assert_eq!(
            resolve_folder("mods\\viper-vicefy\\stations", "mods\\viper-vicefy\\stations", g),
            "C:\\Games\\GTA6\\mods\\viper-vicefy\\stations"
        );
        assert_eq!(
            short_display_path("C:\\Games\\GTA6\\mods\\viper-vicefy\\stations", g),
            "mods\\viper-vicefy\\stations"
        );
        assert_eq!(resolve_folder("D:\\MyRadio", "mods\\viper-vicefy\\stations", g), "D:\\MyRadio");
    }
}
