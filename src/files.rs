//! Music folders: the game folder, `.mp3` / `.wav` scanning, folder creation and path helpers.
//! File access goes through the VIper runtime (`viper_rt::sys`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// A local audio file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    /// Full Windows path (e.g. `D:\GTA6\mods\viper-vicefy\music\nightcall.mp3`).
    pub path: String,
    /// Display name: the file name without its extension.
    pub title: String,
}

/// True for `.mp3` / `.wav` names (any case) without a `"` (which would break MCI's quoting).
pub fn is_supported_audio_file(name: &str) -> bool {
    if name.is_empty() || name.contains('"') {
        return false;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("mp3") || ext.eq_ignore_ascii_case("wav")
}

/// The file name without its extension.
pub fn strip_extension(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => name.to_string(),
    }
}

/// `\` separators, no quotes, no trailing separator (except after a drive: `C:\`).
pub fn normalize_dir(path: &str) -> String {
    let trimmed = path.trim().trim_matches('"');
    let mut out: String = trimmed.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    while out.len() > 3 && out.ends_with('\\') {
        out.pop();
    }
    out
}

/// A drive path (`X:...`) or a UNC path (`\\server\...`).
pub fn is_absolute_windows_path(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || (b.len() >= 2 && b[0] == b'\\' && b[1] == b'\\')
}

/// Joins `dir` and `child` with one `\`.
pub fn join_path(dir: &str, child: &str) -> String {
    let child = child.trim_start_matches(['\\', '/']);
    if dir.is_empty() {
        child.to_string()
    } else if dir.ends_with('\\') {
        format!("{dir}{child}")
    } else {
        format!("{dir}\\{child}")
    }
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Drops trailing `.viper-rt-*` runtime cache folders, so paths land in the real game folder.
pub fn strip_viper_rt_dir(path: &str) -> String {
    let mut cur = normalize_dir(path);
    loop {
        let Some((parent, leaf)) = cur.rsplit_once('\\') else {
            return if starts_with_ignore_ascii_case(&cur, ".viper-rt-") { String::new() } else { cur };
        };
        if !starts_with_ignore_ascii_case(leaf, ".viper-rt-") {
            return cur;
        }
        cur = if parent.len() == 2 && parent.as_bytes()[1] == b':' { format!("{parent}\\") } else { parent.to_string() };
    }
}

/// A short path for menus and notifications (`<game>\mods\...`, or `C:\...\a\b` when long).
pub fn short_display_path(full: &str, game_dir: Option<&str>) -> String {
    let norm = normalize_dir(full);
    if let Some(gd) = game_dir {
        let gd_norm = normalize_dir(gd);
        if !gd_norm.is_empty() && starts_with_ignore_ascii_case(&norm, &gd_norm) {
            let rest = &norm[gd_norm.len()..];
            if rest.is_empty() {
                return "<game>".to_string();
            }
            if gd_norm.ends_with('\\') || rest.starts_with('\\') {
                return format!("<game>\\{}", rest.trim_start_matches('\\'));
            }
        }
    }
    if norm.len() <= 48 {
        return norm;
    }
    let parts: Vec<&str> = norm.split('\\').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 3 {
        let prefix = if norm.starts_with("\\\\") { format!("\\\\{}", parts[0]) } else { parts[0].to_string() };
        return format!("{prefix}\\...\\{}\\{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    }
    norm
}

/// The full path of a configured folder: absolute as given, otherwise relative to the game folder
/// (an empty setting means `default_rel`).
pub fn resolve_folder(setting: &str, default_rel: &str, game_dir: Option<&str>) -> String {
    let norm = normalize_dir(setting);
    if is_absolute_windows_path(&norm) {
        return norm;
    }
    let rel = norm.trim_start_matches('\\');
    let rel = if rel.is_empty() { default_rel } else { rel };
    match game_dir {
        Some(gd) => join_path(gd, rel),
        None => rel.to_string(),
    }
}

/// Whether two folder settings name the same folder (separators and case ignored).
pub fn same_folder(a: &str, b: &str) -> bool {
    normalize_dir(a).trim_start_matches('\\').eq_ignore_ascii_case(normalize_dir(b).trim_start_matches('\\'))
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod imp {
    use super::*;
    use viper_rt::sys::{self, WidePath};

    fn wide(path: &str) -> WidePath {
        WidePath::join(&[], &normalize_dir(path))
    }

    pub fn dir_exists(path: &str) -> bool {
        !path.is_empty() && sys::is_dir(&wide(path))
    }

    pub fn file_exists(path: &str) -> bool {
        !path.is_empty() && sys::file_attributes(&wide(path)).is_some()
    }

    /// Creates a folder and its missing parents (best effort).
    pub fn ensure_dir_all(path: &str) {
        let norm = normalize_dir(path);
        let start = if norm.as_bytes().get(1) == Some(&b':') { 3 } else { 0 };
        for (i, ch) in norm.char_indices().skip(start) {
            if ch == '\\' && i > start {
                sys::create_dir(&wide(&norm[..i]));
            }
        }
        if !norm.is_empty() {
            sys::create_dir(&wide(&norm));
        }
    }

    /// The `.mp3` / `.wav` files directly in `dir`, sorted by name.
    pub fn scan_audio_dir(dir: &str) -> Vec<Track> {
        let norm = normalize_dir(dir);
        if norm.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<Track> = sys::list_dir(&wide(&norm))
            .unwrap_or_default()
            .into_iter()
            .filter(|e| !e.is_dir && is_supported_audio_file(&e.name))
            .map(|e| Track { path: join_path(&norm, &e.name), title: strip_extension(&e.name) })
            .filter(|t| !t.path.contains('"'))
            .collect();
        out.sort_by_key(|t| t.title.to_ascii_lowercase());
        out
    }

    fn current_dir() -> Option<String> {
        type GetCurrentDirectoryW = unsafe extern "system" fn(u32, *mut u16) -> u32;
        let p = unsafe {
            viper::host::resolve_proc("kernelbase.dll", "GetCurrentDirectoryW")
                .or_else(|| viper::host::resolve_proc("kernel32.dll", "GetCurrentDirectoryW"))
        }?;
        let f: GetCurrentDirectoryW = unsafe { core::mem::transmute(p) };
        let mut buf = [0u16; 1024];
        let len = unsafe { f(buf.len() as u32, buf.as_mut_ptr()) } as usize;
        (len > 0 && len < buf.len()).then(|| String::from_utf16_lossy(&buf[..len]))
    }

    /// The game folder: `VIPER_GAME_DIR`, the game executable's folder, or the working folder
    /// (the launcher starts the game there), never a `.viper-rt-*` cache folder. The first one
    /// with a `mods\` folder wins.
    pub fn resolve_game_dir() -> Option<String> {
        let mut candidates: Vec<String> = Vec::new();
        for raw in [viper::host::env_var("VIPER_GAME_DIR"), Some(viper::files::game_folder()), current_dir()]
            .into_iter()
            .flatten()
        {
            let cleaned = strip_viper_rt_dir(&raw);
            if !cleaned.is_empty() && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&cleaned)) {
                candidates.push(cleaned);
            }
        }
        candidates
            .iter()
            .find(|c| dir_exists(&join_path(c, "mods")))
            .or_else(|| candidates.iter().find(|c| dir_exists(c)))
            .or(candidates.first())
            .cloned()
    }

    /// Reads a small text file (an old mod's settings); `None` if it is missing.
    pub fn read_text(path: &str) -> Option<String> {
        sys::read_file(&wide(path), 256 * 1024).and_then(|b| String::from_utf8(b).ok())
    }

    pub fn write_text(path: &str, text: &str) -> bool {
        sys::write_file_atomic(&wide(path), text.as_bytes())
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod imp {
    use super::*;

    pub fn dir_exists(_path: &str) -> bool {
        false
    }
    pub fn file_exists(_path: &str) -> bool {
        false
    }
    pub fn ensure_dir_all(_path: &str) {}
    pub fn scan_audio_dir(_dir: &str) -> Vec<Track> {
        Vec::new()
    }
    pub fn resolve_game_dir() -> Option<String> {
        None
    }
    pub fn read_text(_path: &str) -> Option<String> {
        None
    }
    pub fn write_text(_path: &str, _text: &str) -> bool {
        false
    }
}

pub use imp::{dir_exists, ensure_dir_all, file_exists, read_text, resolve_game_dir, scan_audio_dir, write_text};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_names() {
        assert!(is_supported_audio_file("song.mp3"));
        assert!(is_supported_audio_file("SONG.WAV"));
        assert!(!is_supported_audio_file("notes.txt"));
        assert!(!is_supported_audio_file("bad\"name.mp3"));
        assert_eq!(strip_extension("Vice_Nights.mp3"), "Vice_Nights");
    }

    #[test]
    fn strips_viper_rt_cache_folder() {
        assert_eq!(strip_viper_rt_dir(r"D:\Games\GTA VI\.viper-rt-5819177841e788c8-ca6f533f782f7b4f"), r"D:\Games\GTA VI");
        assert_eq!(strip_viper_rt_dir("D:/Games/GTA VI/.viper-rt-58191778/"), r"D:\Games\GTA VI");
        assert_eq!(strip_viper_rt_dir(r"C:\.viper-rt-aaaa-bbbb"), r"C:\");
        assert_eq!(strip_viper_rt_dir(r"D:\Games\GTA VI"), r"D:\Games\GTA VI");
        assert_eq!(strip_viper_rt_dir(".viper-rt-aaaa-bbbb"), "");
    }

    #[test]
    fn display_paths() {
        assert_eq!(
            short_display_path(r"D:\Games\GTA VI\mods\viper-vicefy\chase", Some(r"D:\Games\GTA VI")),
            r"<game>\mods\viper-vicefy\chase"
        );
        assert_eq!(short_display_path(r"C:\Music\Chase", Some(r"D:\Games\GTA VI")), r"C:\Music\Chase");
        assert_eq!(
            short_display_path(r"C:\Media\Library\Documents\VeryLongFolderName\MyMusic\ChaseOST", Some(r"D:\Games\GTA VI")),
            r"C:\...\MyMusic\ChaseOST"
        );
    }

    #[test]
    fn folder_resolution() {
        assert_eq!(join_path(r"D:\GTA6\", r"\mods\viper-vicefy\music"), r"D:\GTA6\mods\viper-vicefy\music");
        assert_eq!(resolve_folder("", r"mods\viper-vicefy\chase", Some(r"D:\GTA6")), r"D:\GTA6\mods\viper-vicefy\chase");
        assert_eq!(resolve_folder("/mods/old/tracks/", "x", Some(r"D:\GTA6")), r"D:\GTA6\mods\old\tracks");
        assert_eq!(resolve_folder(r"E:\Music\Chase\", "x", Some(r"D:\GTA6")), r"E:\Music\Chase");
        assert!(same_folder("/mods/viper-police-chase-ost/tracks/", r"mods\viper-police-chase-ost\tracks"));
    }
}
