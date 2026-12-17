//! Audio file discovery, recursive folder scanning, text reading, and path helpers.
//!
//! Used by the phone music player, the multi-station custom radio deck, and the chase soundtrack.
//! Everything runs through `viper_rt::sys` (no static Windows imports).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

#[cfg(not(test))]
use core::ffi::c_void;
#[cfg(not(test))]
use viper::host;
#[cfg(not(test))]
use viper_rt::sys::{self, WidePath};

/// Recognized heat-tier subfolder names inside a chase soundtrack folder.
pub const CHASE_LOW_SUBS: &[&str] = &["low", "heat1", "heat2", "1star", "2star"];
pub const CHASE_MID_SUBS: &[&str] = &["mid", "medium", "heat3", "3star"];
pub const CHASE_HIGH_SUBS: &[&str] = &["high", "heat4", "heat5", "heat6", "4star", "5star", "6star"];

/// Which Vicefy relative library is being discovered across candidate roots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryKind {
    Stations,
    Music,
    Chase,
}

/// Result of resolving a configured or default library folder across candidate roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedFolder {
    pub path: String,
    pub root: Option<String>,
    pub reason: &'static str,
    pub searched: Vec<String>,
}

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
///
/// Prefers the first candidate root (across `viper.exe` and `viper.asi` launchers) that exists.
#[cfg(not(test))]
pub fn resolve_game_dir() -> Option<String> {
    let (roots, _) = collect_candidate_roots();
    for r in &roots {
        if folder_exists(&join_path(r, "mods")) {
            return Some(r.clone());
        }
    }
    for r in &roots {
        if folder_exists(r) {
            return Some(r.clone());
        }
    }
    roots.into_iter().next()
}

#[cfg(test)]
pub fn resolve_game_dir() -> Option<String> {
    None
}

/// All deduplicated candidate root directories (`exe_dir`, runtime CLI game dir, VIper Launcher's
/// saved game dir, `%VIPER_HOME%` / `%LOCALAPPDATA%\VIper`, `%VIPER_MODS_DIR%` parent, `cwd`).
#[cfg(not(test))]
pub fn all_candidate_roots() -> Vec<String> {
    collect_candidate_roots().0
}

#[cfg(test)]
pub fn all_candidate_roots() -> Vec<String> {
    Vec::new()
}

/// Strips any trailing `.viper-rt-*` runtime cache component(s) so paths resolve to the persistent root.
pub fn strip_viper_rt_dir(path: &str) -> String {
    let mut cur = normalize_dir(path);
    loop {
        let Some((parent, leaf)) = cur.rsplit_once('\\') else {
            if leaf_is_viper_rt(&cur) {
                return String::new();
            }
            return cur;
        };
        if leaf_is_viper_rt(leaf) {
            if parent.len() == 2 && parent.as_bytes()[1] == b':' {
                cur = format!("{parent}\\");
            } else {
                cur = parent.to_string();
            }
        } else {
            return cur;
        }
    }
}

fn leaf_is_viper_rt(s: &str) -> bool {
    let prefix = b".viper-rt-";
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Parent directory of a Windows path, preserving drive roots like `C:\`.
pub fn parent_dir(path: &str) -> Option<String> {
    let norm = normalize_dir(path);
    if norm.len() <= 3 {
        return None;
    }
    let idx = norm.rfind('\\')?;
    if idx == 0 {
        return None;
    }
    if idx == 2 && norm.as_bytes().get(1) == Some(&b':') {
        return Some(norm[..=idx].to_string());
    }
    Some(norm[..idx].to_string())
}

fn ends_with_exe_like(path: &str) -> bool {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("exe")
        || ext.eq_ignore_ascii_case("viper")
        || ext.eq_ignore_ascii_case("xex")
}

/// Converts a raw config path (either a game exe path or a folder path) into a normalized absolute directory.
pub fn dir_from_exe_or_dir(raw: &str) -> Option<String> {
    let norm = strip_viper_rt_dir(raw);
    if norm.is_empty() || !is_absolute_path(&norm) {
        return None;
    }
    if ends_with_exe_like(&norm) {
        parent_dir(&norm).map(|p| strip_viper_rt_dir(&p))
    } else {
        Some(norm)
    }
}

fn unescape_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('/') => out.push('/'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parses a `key = "value"` or `key = 'value'` entry from a TOML config (zero-panic, `no_std`).
pub fn parse_toml_path_key(text: &str, keys: &[&str]) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if !keys.iter().any(|wanted| key.eq_ignore_ascii_case(wanted)) {
            continue;
        }
        let v = v.trim();
        let val = if let Some(rest) = v.strip_prefix('"') {
            let mut raw = String::new();
            let mut escaped = false;
            for c in rest.chars() {
                if escaped {
                    raw.push('\\');
                    raw.push(c);
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    break;
                } else {
                    raw.push(c);
                }
            }
            unescape_quoted(&raw)
        } else if let Some(rest) = v.strip_prefix('\'') {
            rest.split('\'').next().unwrap_or("").to_string()
        } else {
            v.split('#').next().unwrap_or("").trim().to_string()
        };
        if let Some(dir) = dir_from_exe_or_dir(&val) {
            return Some(dir);
        }
    }
    None
}

/// Parses a `"key": "value"` string entry from a JSON config (zero-panic, `no_std`).
pub fn parse_json_path_key(text: &str, keys: &[&str]) -> Option<String> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let key_start = i + 1;
        i += 1;
        let mut esc = false;
        while i < len {
            let b = bytes[i];
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                break;
            }
            i += 1;
        }
        if i >= len {
            break;
        }
        let key = &text[key_start..i];
        i += 1;

        let mut j = i;
        while j < len && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= len || bytes[j] != b':' {
            continue;
        }
        j += 1;
        while j < len && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= len || bytes[j] != b'"' {
            continue;
        }
        let val_start = j + 1;
        j += 1;
        let mut val_esc = false;
        while j < len {
            let b = bytes[j];
            if val_esc {
                val_esc = false;
            } else if b == b'\\' {
                val_esc = true;
            } else if b == b'"' {
                break;
            }
            j += 1;
        }
        if j >= len {
            break;
        }
        let raw_val = &text[val_start..j];
        i = j + 1;

        if keys.iter().any(|wanted| key.eq_ignore_ascii_case(wanted)) {
            let unescaped = unescape_quoted(raw_val);
            if let Some(dir) = dir_from_exe_or_dir(&unescaped) {
                return Some(dir);
            }
        }
    }
    None
}

/// Parses a plain single-line directory/exe file such as `game-dir.txt`.
pub fn parse_plain_dir_file(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(dir) = dir_from_exe_or_dir(trimmed) {
            return Some(dir);
        }
    }
    None
}

/// Extracts candidate game directories from the process command line (skipping argv[0]).
pub fn parse_cmdline_game_dirs(cmdline: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for c in cmdline.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            ch if ch.is_ascii_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(core::mem::take(&mut cur));
                }
            }
            ch => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    let mut out = Vec::new();
    for tok in tokens.into_iter().skip(1) {
        let candidate = tok.split_once('=').map(|(_, rhs)| rhs).unwrap_or(tok.as_str());
        let norm = normalize_dir(candidate);
        if is_absolute_path(&norm) && ends_with_exe_like(&norm) {
            if let Some(parent) = parent_dir(&norm) {
                push_unique_root(&mut out, parent);
            }
        }
    }
    out
}

pub fn push_unique_root(list: &mut Vec<String>, dir: String) {
    let cleaned = strip_viper_rt_dir(&dir);
    if cleaned.is_empty() {
        return;
    }
    if !list.iter().any(|c| c.eq_ignore_ascii_case(&cleaned)) {
        list.push(cleaned);
    }
}

fn strip_mods_prefix(rel: &str) -> Option<&str> {
    let trimmed = rel.trim().trim_start_matches(['\\', '/']);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 5
        && bytes[..4].eq_ignore_ascii_case(b"mods")
        && (bytes[4] == b'\\' || bytes[4] == b'/')
    {
        Some(&trimmed[5..])
    } else {
        None
    }
}

/// Builds ordered, case-insensitively deduplicated `(candidate_path, root_dir)` pairs for `rel`.
pub fn build_candidate_dirs(
    rel: &str,
    roots: &[String],
    viper_mods_dir: Option<&str>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let rel_clean = normalize_dir(rel);
    let rel_clean = rel_clean.trim_start_matches('\\');
    for root in roots {
        let joined = join_path(root, rel_clean);
        if !joined.is_empty() && !out.iter().any(|(p, _)| p.eq_ignore_ascii_case(&joined)) {
            out.push((joined, root.clone()));
        }
    }
    if let Some(mods_dir) = viper_mods_dir {
        let mods_norm = normalize_dir(mods_dir);
        if let Some(after_mods) = strip_mods_prefix(rel_clean) {
            let joined = join_path(&mods_norm, after_mods);
            let root = parent_dir(&mods_norm).unwrap_or(mods_norm);
            if !joined.is_empty() && !out.iter().any(|(p, _)| p.eq_ignore_ascii_case(&joined)) {
                out.push((joined, root));
            }
        }
    }
    out
}

/// Smart multi-tier folder resolution across candidate roots:
/// 1. Explicit absolute path -> use directly.
/// 2. First candidate `<root>\<rel>` containing actual audio / playlist / stream content (`has_content`).
/// 3. Optional secondary match (e.g. station subfolders created before files are dropped, `has_secondary`).
/// 4. First candidate `<root>\<rel>` that already exists as a directory (`is_dir`).
/// 5. When `create_if_missing` is true, first candidate that can be created (`create_dir`), so a
///    read-only `exe_dir` automatically falls back to `%LOCALAPPDATA%\VIper`.
pub fn select_folder_with<FContent, FSecondary, FExists, FCreate>(
    configured: &str,
    default_rel: &str,
    roots: &[String],
    viper_mods_dir: Option<&str>,
    create_if_missing: bool,
    mut has_content: FContent,
    mut has_secondary: FSecondary,
    mut is_dir: FExists,
    mut create_dir: FCreate,
) -> ResolvedFolder
where
    FContent: FnMut(&str) -> bool,
    FSecondary: FnMut(&str) -> bool,
    FExists: FnMut(&str) -> bool,
    FCreate: FnMut(&str) -> bool,
{
    let raw = configured.trim().trim_matches('"');
    let chosen = if raw.is_empty() { default_rel } else { raw };
    let normalized = trim_slashes(chosen).replace('/', "\\");
    if is_absolute_path(&normalized) {
        return ResolvedFolder {
            searched: vec![normalized.clone()],
            path: normalized,
            root: roots.first().cloned(),
            reason: "absolute",
        };
    }

    let rel_trimmed = normalized.trim_start_matches('\\');
    let rel = if rel_trimmed.is_empty() { default_rel } else { rel_trimmed };
    let pairs = build_candidate_dirs(rel, roots, viper_mods_dir);
    let searched: Vec<String> = pairs.iter().map(|(p, _)| p.clone()).collect();

    for (cand, root) in &pairs {
        if has_content(cand) {
            return ResolvedFolder {
                path: cand.clone(),
                root: Some(root.clone()),
                reason: "has-tracks",
                searched,
            };
        }
    }

    for (cand, root) in &pairs {
        if has_secondary(cand) {
            return ResolvedFolder {
                path: cand.clone(),
                root: Some(root.clone()),
                reason: "has-subfolders",
                searched,
            };
        }
    }

    for (cand, root) in &pairs {
        if is_dir(cand) {
            return ResolvedFolder {
                path: cand.clone(),
                root: Some(root.clone()),
                reason: "existing-dir",
                searched,
            };
        }
    }

    if create_if_missing {
        for (cand, root) in &pairs {
            if create_dir(cand) {
                return ResolvedFolder {
                    path: cand.clone(),
                    root: Some(root.clone()),
                    reason: "created-default",
                    searched,
                };
            }
        }
    }

    if let Some((cand, root)) = pairs.first() {
        ResolvedFolder {
            path: cand.clone(),
            root: Some(root.clone()),
            reason: "fallback",
            searched,
        }
    } else {
        ResolvedFolder {
            path: rel.to_string(),
            root: None,
            reason: "fallback",
            searched,
        }
    }
}

#[cfg(not(test))]
mod win_env {
    use super::*;

    type GetModuleFileNameWFn = unsafe extern "system" fn(*mut c_void, *mut u16, u32) -> u32;
    type GetCurrentDirectoryWFn = unsafe extern "system" fn(u32, *mut u16) -> u32;
    type GetEnvironmentVariableWFn = unsafe extern "system" fn(*const u16, *mut u16, u32) -> u32;
    type GetCommandLineWFn = unsafe extern "system" fn() -> *const u16;

    unsafe fn kernel32<T: Copy>(name: &str) -> Option<T> {
        let p = host::resolve_proc("kernelbase.dll", name)
            .or_else(|| host::resolve_proc("kernel32.dll", name))?;
        Some(core::mem::transmute_copy::<*const c_void, T>(&p))
    }

    pub fn exe_dir() -> Option<String> {
        unsafe {
            let f: GetModuleFileNameWFn = kernel32("GetModuleFileNameW")?;
            let mut buf = [0u16; 1024];
            let n = f(core::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) as usize;
            if n == 0 || n >= buf.len() {
                return None;
            }
            let full = String::from_utf16_lossy(&buf[..n]);
            parent_dir(&full)
        }
    }

    pub fn cwd_dir() -> Option<String> {
        unsafe {
            let f: GetCurrentDirectoryWFn = kernel32("GetCurrentDirectoryW")?;
            let mut buf = [0u16; 1024];
            let n = f(buf.len() as u32, buf.as_mut_ptr()) as usize;
            if n == 0 || n >= buf.len() {
                return None;
            }
            let dir = normalize_dir(&String::from_utf16_lossy(&buf[..n]));
            if dir.is_empty() { None } else { Some(dir) }
        }
    }

    pub fn env_var(name: &str) -> Option<String> {
        unsafe {
            let f: GetEnvironmentVariableWFn = kernel32("GetEnvironmentVariableW")?;
            let wname: Vec<u16> = name.encode_utf16().chain(core::iter::once(0)).collect();
            let mut buf = [0u16; 1024];
            let n = f(wname.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) as usize;
            if n == 0 || n >= buf.len() {
                return None;
            }
            let s = String::from_utf16_lossy(&buf[..n]);
            let trimmed = s.trim();
            if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
        }
    }

    pub fn command_line() -> Option<String> {
        unsafe {
            let f: GetCommandLineWFn = kernel32("GetCommandLineW")?;
            let p = f();
            if p.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < 4096 && *p.add(len) != 0 {
                len += 1;
            }
            if len == 0 {
                return None;
            }
            Some(String::from_utf16_lossy(core::slice::from_raw_parts(p, len)))
        }
    }
}

#[cfg(not(test))]
fn scan_config_dir_for_game_dir(cfg_dir: &str, out: &mut Vec<String>) {
    const TOML_FILES: [&str; 4] = [
        ".viper-update-state.toml",
        "config.toml",
        "settings.toml",
        "viper.toml",
    ];
    const TOML_KEYS: [&str; 4] = ["game_exe", "game_dir", "game_path", "gameDir"];
    for file in TOML_FILES {
        if let Some(text) = read_text_file(&join_path(cfg_dir, file), 64 * 1024) {
            if let Some(dir) = parse_toml_path_key(&text, &TOML_KEYS) {
                push_unique_root(out, dir);
            }
        }
    }

    const JSON_FILES: [&str; 3] = [
        "settings.json",
        "viper-launcher.json",
        "launcher-config.json",
    ];
    const JSON_KEYS: [&str; 5] = [
        "game_exe",
        "game_dir",
        "gameDir",
        "game_path",
        "gamePath",
    ];
    for file in JSON_FILES {
        if let Some(text) = read_text_file(&join_path(cfg_dir, file), 64 * 1024) {
            if let Some(dir) = parse_json_path_key(&text, &JSON_KEYS) {
                push_unique_root(out, dir);
            }
        }
    }

    if let Some(text) = read_text_file(&join_path(cfg_dir, "game-dir.txt"), 4096) {
        if let Some(dir) = parse_plain_dir_file(&text) {
            push_unique_root(out, dir);
        }
    }
}

#[cfg(not(test))]
fn collect_candidate_roots() -> (Vec<String>, Option<String>) {
    let mut roots: Vec<String> = Vec::new();

    if let Some(vgd) = win_env::env_var("VIPER_GAME_DIR") {
        push_unique_root(&mut roots, vgd);
    }
    let gf = viper::files::game_folder();
    if !gf.is_empty() {
        push_unique_root(&mut roots, gf);
    }
    let exe = win_env::exe_dir();
    if let Some(ref d) = exe {
        push_unique_root(&mut roots, d.clone());
    }
    if let Some(cmdline) = win_env::command_line() {
        for d in parse_cmdline_game_dirs(&cmdline) {
            push_unique_root(&mut roots, d);
        }
    }

    let viper_home = win_env::env_var("VIPER_HOME")
        .or_else(|| win_env::env_var("LOCALAPPDATA").map(|la| join_path(&la, "VIper")));

    let mut configured_game_dirs = Vec::new();
    if let Some(ref vh) = viper_home {
        scan_config_dir_for_game_dir(vh, &mut configured_game_dirs);
    }
    if let Some(ref ed) = exe {
        scan_config_dir_for_game_dir(ed, &mut configured_game_dirs);
    }
    if let Some(appdata) = win_env::env_var("APPDATA") {
        scan_config_dir_for_game_dir(&join_path(&appdata, "com.larp.launcher"), &mut configured_game_dirs);
    }
    if let Some(larp_dir) = win_env::env_var("LARP_GAME_DIR") {
        if let Some(d) = dir_from_exe_or_dir(&larp_dir) {
            push_unique_root(&mut configured_game_dirs, d);
        }
    }
    for d in configured_game_dirs {
        push_unique_root(&mut roots, d);
    }

    if let Some(vh) = viper_home {
        push_unique_root(&mut roots, vh);
    }

    let viper_mods_dir = win_env::env_var("VIPER_MODS_DIR").map(|d| normalize_dir(&d));
    if let Some(ref md) = viper_mods_dir {
        if let Some(parent) = parent_dir(md) {
            push_unique_root(&mut roots, parent);
        }
    }

    if let Some(cwd) = win_env::cwd_dir() {
        push_unique_root(&mut roots, cwd);
    }

    (roots, viper_mods_dir)
}

#[cfg(not(test))]
fn dir_has_library_content(dir: &str, kind: LibraryKind) -> bool {
    if !folder_exists(dir) {
        return false;
    }
    match kind {
        LibraryKind::Stations | LibraryKind::Music => {
            let tree = scan_tree_recursive(dir);
            !tree.audio_tracks.is_empty()
                || !tree.playlist_files.is_empty()
                || !tree.stream_files.is_empty()
        }
        LibraryKind::Chase => {
            if !scan_audio_dir(dir).is_empty() {
                return true;
            }
            for sub in CHASE_LOW_SUBS
                .iter()
                .chain(CHASE_MID_SUBS.iter())
                .chain(CHASE_HIGH_SUBS.iter())
            {
                if !scan_audio_dir(&join_path(dir, sub)).is_empty() {
                    return true;
                }
            }
            false
        }
    }
}

/// Resolves a Vicefy library folder (`stations/`, `music/`, `chase/`) across all candidate roots
/// (`viper.exe` and `viper.asi` inside VODKA/VIctory/Darner/external launchers).
#[cfg(not(test))]
pub fn resolve_library_folder(
    configured: &str,
    default_rel: &str,
    kind: LibraryKind,
    create_if_missing: bool,
) -> ResolvedFolder {
    let (roots, viper_mods_dir) = collect_candidate_roots();
    select_folder_with(
        configured,
        default_rel,
        &roots,
        viper_mods_dir.as_deref(),
        create_if_missing,
        |dir| dir_has_library_content(dir, kind),
        |dir| kind == LibraryKind::Stations && !list_subdirs(dir).is_empty(),
        folder_exists,
        ensure_dir_all,
    )
}

#[cfg(test)]
pub fn resolve_library_folder(
    configured: &str,
    default_rel: &str,
    _kind: LibraryKind,
    create_if_missing: bool,
) -> ResolvedFolder {
    select_folder_with(
        configured,
        default_rel,
        &[],
        None,
        create_if_missing,
        |_| false,
        |_| false,
        |_| false,
        |_| false,
    )
}

/// Creates `dir` and any missing parent directories, returning whether the directory exists afterward.
#[cfg(not(test))]
pub fn ensure_dir_all(dir: &str) -> bool {
    let clean = trim_slashes(dir).replace('/', "\\");
    if clean.is_empty() {
        return false;
    }
    let wp_final = WidePath::join(&[], &clean);
    if sys::is_dir(&wp_final) {
        return true;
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
    sys::is_dir(&wp_final)
}

#[cfg(test)]
pub fn ensure_dir_all(_dir: &str) -> bool {
    false
}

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

    #[test]
    fn multi_root_parsers_handle_toml_json_cmdline_and_game_dir_txt() {
        let toml = "game_exe = \"D:\\\\GTA VI\\\\game_xsx.exe\"\n";
        assert_eq!(
            parse_toml_path_key(toml, &["game_exe"]).as_deref(),
            Some("D:\\GTA VI")
        );

        let json = r#"{"paths":{"gameDir":"E:\\Games\\GTAVI"}}"#;
        assert_eq!(
            parse_json_path_key(json, &["gameDir"]).as_deref(),
            Some("E:\\Games\\GTAVI")
        );

        let cmd = "\"C:\\VODKA\\vodka.exe\" run \"F:\\GTA VI\\game_xsx.exe\" --execute";
        assert_eq!(parse_cmdline_game_dirs(cmd), vec!["F:\\GTA VI".to_string()]);

        assert_eq!(
            parse_plain_dir_file("G:\\GTA6\\game_xsx.exe\n").as_deref(),
            Some("G:\\GTA6")
        );
    }

    #[test]
    fn select_folder_prefers_absolute_then_tracks_then_subfolders_then_existing_then_writable() {
        let roots = vec![
            "C:\\Program Files\\VODKA".to_string(),
            "D:\\GTA VI".to_string(),
            "D:\\ViperHome\\AppData\\Local\\VIper".to_string(),
        ];
        let rel = "mods\\viper-vicefy\\stations";

        // 1. Absolute path preserved verbatim
        let abs = select_folder_with(
            "X:\\MyStations\\",
            rel,
            &roots,
            None,
            true,
            |_| false,
            |_| false,
            |_| false,
            |_| false,
        );
        assert_eq!(abs.path, "X:\\MyStations");
        assert_eq!(abs.reason, "absolute");

        // 2. Root with actual tracks/streams wins over empty folder in runtime exe_dir
        let tracks = select_folder_with(
            rel,
            rel,
            &roots,
            None,
            true,
            |p| p.eq_ignore_ascii_case("D:\\GTA VI\\mods\\viper-vicefy\\stations"),
            |_| false,
            |p| p.eq_ignore_ascii_case("C:\\Program Files\\VODKA\\mods\\viper-vicefy\\stations"),
            |_| true,
        );
        assert_eq!(tracks.path, "D:\\GTA VI\\mods\\viper-vicefy\\stations");
        assert_eq!(tracks.reason, "has-tracks");

        // 3. Root with station subfolders wins over empty existing dir
        let subs = select_folder_with(
            rel,
            rel,
            &roots,
            None,
            true,
            |_| false,
            |p| p.contains("VIper"),
            |p| p.contains("VODKA"),
            |_| true,
        );
        assert_eq!(subs.path, "D:\\ViperHome\\AppData\\Local\\VIper\\mods\\viper-vicefy\\stations");
        assert_eq!(subs.reason, "has-subfolders");

        // 4. Read-only Program Files falls back to writable %LOCALAPPDATA%\VIper
        let created = select_folder_with(
            rel,
            rel,
            &roots,
            Some("Z:\\SharedMods"),
            true,
            |_| false,
            |_| false,
            |_| false,
            |p| p.contains("VIper"),
        );
        assert_eq!(created.path, "D:\\ViperHome\\AppData\\Local\\VIper\\mods\\viper-vicefy\\stations");
        assert_eq!(created.reason, "created-default");
        assert!(created.searched.iter().any(|s| s == "Z:\\SharedMods\\viper-vicefy\\stations"));
    }
}
