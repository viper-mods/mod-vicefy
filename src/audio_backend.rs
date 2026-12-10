//! PEB-resolved Win32 audio playback (`winmm.dll` MCI) and music folder scanning
//! (`kernelbase`/`kernel32`) for Vicefy's on-foot & anywhere streaming library.
//!
//! VIper mods are freestanding `#![no_std]` DLLs with zero static Windows imports.
//! All Win32 procedures are resolved dynamically via `viper::host` (`PEB.Ldr`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const MCI_ALIAS: &str = "viper_vicefy";

/// A discovered local audio track in `mods\viper-vicefy\music\`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTrack {
    /// Full Windows path (e.g. `D:\GTA6\mods\viper-vicefy\music\nightcall.mp3`).
    pub path: String,
    /// Display title without folder or extension.
    pub title: String,
}

/// Returns true if `name` has an `.mp3` or `.wav` extension (case-insensitive) and contains no `"`
/// (which would break MCI quoted path syntax).
pub fn is_supported_audio_file(name: &str) -> bool {
    if name.contains('"') || name.is_empty() {
        return false;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("mp3") || ext.eq_ignore_ascii_case("wav")
}

/// Strips the file extension for a clean HUD/menu title.
pub fn strip_extension(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => name.to_string(),
    }
}

/// Normalizes slashes to Windows backslashes and trims trailing separators.
pub fn normalize_dir(path: &str) -> String {
    let trimmed = path.trim().trim_matches('"');
    let mut out = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        out.push(if c == '/' { '\\' } else { c });
    }
    while out.len() > 3 && out.ends_with('\\') {
        out.pop();
    }
    out
}

/// Joins `dir` and `child` with a single `\`.
pub fn join_path(dir: &str, child: &str) -> String {
    let child = child.trim_start_matches(['\\', '/']);
    if dir.is_empty() {
        return child.to_string();
    }
    if dir.ends_with('\\') {
        format!("{dir}{child}")
    } else {
        format!("{dir}\\{child}")
    }
}

/// Strips any trailing `.viper-rt-*` runtime cache directory component(s) so paths always
/// resolve to the persistent parent game directory instead of the ephemeral runtime folder.
pub fn strip_viper_rt_dir(path: &str) -> String {
    let mut cur = normalize_dir(path);
    loop {
        let Some((parent, leaf)) = cur.rsplit_once('\\') else {
            if starts_with_ignore_ascii_case(&cur, ".viper-rt-") {
                return String::new();
            }
            return cur;
        };
        if starts_with_ignore_ascii_case(leaf, ".viper-rt-") {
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

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod imp {
    use super::*;
    use core::cell::UnsafeCell;
    use core::ffi::c_void;
    use core::mem::MaybeUninit;
    use core::sync::atomic::{AtomicU8, Ordering};

    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    #[repr(C)]
    struct Win32FindDataW {
        dw_file_attributes: u32,
        ft_creation_time: [u32; 2],
        ft_last_access_time: [u32; 2],
        ft_last_write_time: [u32; 2],
        n_file_size_high: u32,
        n_file_size_low: u32,
        dw_reserved0: u32,
        dw_reserved1: u32,
        c_file_name: [u16; 260],
        c_alternate_file_name: [u16; 14],
    }

    type FnLoadLibraryW = unsafe extern "system" fn(*const u16) -> *const u8;
    type FnFindFirstFileW = unsafe extern "system" fn(*const u16, *mut Win32FindDataW) -> *mut c_void;
    type FnFindNextFileW = unsafe extern "system" fn(*mut c_void, *mut Win32FindDataW) -> i32;
    type FnFindClose = unsafe extern "system" fn(*mut c_void) -> i32;
    type FnCreateDirectoryW = unsafe extern "system" fn(*const u16, *mut c_void) -> i32;
    type FnGetFileAttributesW = unsafe extern "system" fn(*const u16) -> u32;
    type FnGetCurrentDirectoryW = unsafe extern "system" fn(u32, *mut u16) -> u32;
    type FnGetEnvironmentVariableW = unsafe extern "system" fn(*const u16, *mut u16, u32) -> u32;
    type FnGetModuleFileNameW = unsafe extern "system" fn(*mut c_void, *mut u16, u32) -> u32;
    type FnMciSendStringW = unsafe extern "system" fn(*const u16, *mut u16, u32, *mut c_void) -> u32;

    struct BackendApi {
        find_first_file_w: FnFindFirstFileW,
        find_next_file_w: FnFindNextFileW,
        find_close: FnFindClose,
        create_directory_w: Option<FnCreateDirectoryW>,
        get_file_attributes_w: Option<FnGetFileAttributesW>,
        get_current_directory_w: Option<FnGetCurrentDirectoryW>,
        get_environment_variable_w: Option<FnGetEnvironmentVariableW>,
        get_module_file_name_w: Option<FnGetModuleFileNameW>,
        mci_send_string_w: Option<FnMciSendStringW>,
    }

    struct ApiCell(UnsafeCell<MaybeUninit<BackendApi>>);
    unsafe impl Sync for ApiCell {}

    static API_STATE: AtomicU8 = AtomicU8::new(0);
    static API_CELL: ApiCell = ApiCell(UnsafeCell::new(MaybeUninit::uninit()));

    fn to_wide_nul(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    unsafe fn resolve_kernel(name: &str) -> Option<*const c_void> {
        viper::host::resolve_proc("kernelbase.dll", name)
            .or_else(|| viper::host::resolve_proc("kernel32.dll", name))
    }

    unsafe fn resolve_all() -> Option<BackendApi> {
        let find_first_file_w = resolve_kernel("FindFirstFileW")?;
        let find_next_file_w = resolve_kernel("FindNextFileW")?;
        let find_close = resolve_kernel("FindClose")?;
        let create_directory_w = resolve_kernel("CreateDirectoryW");
        let get_file_attributes_w = resolve_kernel("GetFileAttributesW");
        let get_current_directory_w = resolve_kernel("GetCurrentDirectoryW");
        let get_environment_variable_w = resolve_kernel("GetEnvironmentVariableW");
        let get_module_file_name_w = resolve_kernel("GetModuleFileNameW");

        let winmm_base = viper::host::find_module("winmm.dll").or_else(|| {
            let load_lib_ptr = resolve_kernel("LoadLibraryW")?;
            let load_lib: FnLoadLibraryW = core::mem::transmute(load_lib_ptr);
            let wide = to_wide_nul("winmm.dll");
            let base = load_lib(wide.as_ptr());
            (!base.is_null()).then_some(base)
        });

        let mci_send_string_w = winmm_base
            .and_then(|base| viper::host::find_export(base, "mciSendStringW"))
            .map(|p| core::mem::transmute::<*const c_void, FnMciSendStringW>(p));

        Some(BackendApi {
            find_first_file_w: core::mem::transmute(find_first_file_w),
            find_next_file_w: core::mem::transmute(find_next_file_w),
            find_close: core::mem::transmute(find_close),
            create_directory_w: create_directory_w.map(|p| core::mem::transmute(p)),
            get_file_attributes_w: get_file_attributes_w.map(|p| core::mem::transmute(p)),
            get_current_directory_w: get_current_directory_w.map(|p| core::mem::transmute(p)),
            get_environment_variable_w: get_environment_variable_w.map(|p| core::mem::transmute(p)),
            get_module_file_name_w: get_module_file_name_w.map(|p| core::mem::transmute(p)),
            mci_send_string_w,
        })
    }

    fn api() -> Option<&'static BackendApi> {
        loop {
            match API_STATE.load(Ordering::Acquire) {
                2 => return Some(unsafe { (*API_CELL.0.get()).assume_init_ref() }),
                3 => return None,
                0 => {
                    if API_STATE
                        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        match unsafe { resolve_all() } {
                            Some(resolved) => {
                                unsafe { (*API_CELL.0.get()).write(resolved) };
                                API_STATE.store(2, Ordering::Release);
                                return Some(unsafe { (*API_CELL.0.get()).assume_init_ref() });
                            }
                            None => {
                                API_STATE.store(3, Ordering::Release);
                                return None;
                            }
                        }
                    }
                }
                _ => core::hint::spin_loop(),
            }
        }
    }

    pub fn is_audio_available() -> bool {
        api().and_then(|a| a.mci_send_string_w).is_some()
    }

    fn dir_exists(path: &str) -> bool {
        let Some(f) = api().and_then(|a| a.get_file_attributes_w) else {
            return false;
        };
        let norm = normalize_dir(path);
        if norm.is_empty() {
            return false;
        }
        let wide = to_wide_nul(&norm);
        let attrs = unsafe { f(wide.as_ptr()) };
        attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
    }

    fn env_var(name: &str) -> Option<String> {
        let f = api()?.get_environment_variable_w?;
        let wide_name = to_wide_nul(name);
        let mut buf = [0u16; 1024];
        let len = unsafe { f(wide_name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    fn current_dir() -> Option<String> {
        let f = api()?.get_current_directory_w?;
        let mut buf = [0u16; 1024];
        let len = unsafe { f(buf.len() as u32, buf.as_mut_ptr()) } as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    fn host_exe_dir() -> Option<String> {
        let f = api()?.get_module_file_name_w?;
        let mut buf = [0u16; 1024];
        let len = unsafe { f(core::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len]);
        let (dir, _) = full.rsplit_once(['\\', '/'])?;
        Some(dir.to_string())
    }

    pub fn resolve_game_dir() -> Option<String> {
        let mut candidates: Vec<String> = Vec::new();
        let mut push_candidate = |raw: Option<String>| {
            if let Some(s) = raw {
                let cleaned = strip_viper_rt_dir(&s);
                if !cleaned.is_empty()
                    && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&cleaned))
                {
                    candidates.push(cleaned);
                }
            }
        };

        push_candidate(env_var("VIPER_GAME_DIR"));
        let gf = viper::files::game_folder();
        if !gf.is_empty() {
            push_candidate(Some(gf));
        }
        push_candidate(current_dir());
        push_candidate(host_exe_dir());

        for c in &candidates {
            if dir_exists(&join_path(c, "mods")) {
                return Some(c.clone());
            }
        }
        for c in &candidates {
            if dir_exists(c) {
                return Some(c.clone());
            }
        }
        candidates.into_iter().next()
    }

    pub fn ensure_dir_all(path: &str) {
        let Some(f) = api().and_then(|a| a.create_directory_w) else {
            return;
        };
        let norm = normalize_dir(path);
        let bytes = norm.as_bytes();
        let start = if bytes.len() >= 3 && bytes[1] == b':' && bytes[2] == b'\\' {
            3
        } else {
            0
        };
        for (i, ch) in norm.char_indices().skip(start) {
            if ch == '\\' && i > start {
                let sub = &norm[..i];
                let wide = to_wide_nul(sub);
                unsafe { f(wide.as_ptr(), core::ptr::null_mut()) };
            }
        }
        if !norm.is_empty() {
            let wide = to_wide_nul(&norm);
            unsafe { f(wide.as_ptr(), core::ptr::null_mut()) };
        }
    }

    pub fn scan_audio_dir(dir: &str) -> Vec<LocalTrack> {
        let mut out = Vec::new();
        let Some(a) = api() else {
            return out;
        };
        let norm = normalize_dir(dir);
        if norm.is_empty() {
            return out;
        }
        let pattern = join_path(&norm, "*");
        let wide_pat = to_wide_nul(&pattern);

        let mut data: Win32FindDataW = unsafe { core::mem::zeroed() };
        let handle = unsafe { (a.find_first_file_w)(wide_pat.as_ptr(), &mut data) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return out;
        }

        loop {
            let is_dir = (data.dw_file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
            if !is_dir {
                let nul_pos = data
                    .c_file_name
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(data.c_file_name.len());
                let name = String::from_utf16_lossy(&data.c_file_name[..nul_pos]);
                if is_supported_audio_file(&name) {
                    let full_path = join_path(&norm, &name);
                    if !full_path.contains('"') {
                        out.push(LocalTrack {
                            path: full_path,
                            title: strip_extension(&name),
                        });
                    }
                }
            }
            let next = unsafe { (a.find_next_file_w)(handle, &mut data) };
            if next == 0 {
                break;
            }
        }
        unsafe { (a.find_close)(handle) };

        out.sort_by(|x, y| x.title.to_ascii_lowercase().cmp(&y.title.to_ascii_lowercase()));
        out
    }

    pub fn mci_cmd(cmd: &str) -> core::result::Result<String, u32> {
        let Some(f) = api().and_then(|a| a.mci_send_string_w) else {
            return Err(u32::MAX);
        };
        let wide = to_wide_nul(cmd);
        let mut ret_buf = [0u16; 128];
        let code = unsafe {
            f(
                wide.as_ptr(),
                ret_buf.as_mut_ptr(),
                ret_buf.len() as u32,
                core::ptr::null_mut(),
            )
        };
        if code == 0 {
            let nul_pos = ret_buf.iter().position(|&c| c == 0).unwrap_or(ret_buf.len());
            Ok(String::from_utf16_lossy(&ret_buf[..nul_pos]))
        } else {
            Err(code)
        }
    }

    pub fn mci_stop_and_close() {
        let _ = mci_cmd(&format!("stop {MCI_ALIAS}"));
        let _ = mci_cmd(&format!("close {MCI_ALIAS}"));
    }

    pub fn mci_play(path: &str, volume_pct: u8) -> core::result::Result<(), u32> {
        mci_stop_and_close();
        let open_mpeg = format!("open \"{path}\" type mpegvideo alias {MCI_ALIAS}");
        if let Err(first_err) = mci_cmd(&open_mpeg) {
            let open_auto = format!("open \"{path}\" alias {MCI_ALIAS}");
            if mci_cmd(&open_auto).is_err() {
                return Err(first_err);
            }
        }
        let _ = mci_set_volume(volume_pct);
        mci_cmd(&format!("play {MCI_ALIAS}")).map(|_| ())
    }

    pub fn mci_pause() -> core::result::Result<(), u32> {
        mci_cmd(&format!("pause {MCI_ALIAS}")).map(|_| ())
    }

    pub fn mci_resume() -> core::result::Result<(), u32> {
        mci_cmd(&format!("resume {MCI_ALIAS}")).map(|_| ())
    }

    pub fn mci_set_volume(volume_pct: u8) -> core::result::Result<(), u32> {
        let vol_mci = (volume_pct.min(100) as u32) * 10;
        mci_cmd(&format!("setaudio {MCI_ALIAS} volume to {vol_mci}")).map(|_| ())
    }

    pub fn mci_is_playing() -> bool {
        match mci_cmd(&format!("status {MCI_ALIAS} mode")) {
            Ok(mode) => mode.trim().eq_ignore_ascii_case("playing"),
            Err(_) => false,
        }
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod imp {
    use super::*;

    pub fn is_audio_available() -> bool {
        false
    }
    pub fn resolve_game_dir() -> Option<String> {
        None
    }
    pub fn ensure_dir_all(_path: &str) {}
    pub fn scan_audio_dir(_dir: &str) -> Vec<LocalTrack> {
        Vec::new()
    }
    pub fn mci_stop_and_close() {}
    pub fn mci_play(_path: &str, _volume_pct: u8) -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn mci_pause() -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn mci_resume() -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn mci_set_volume(_volume_pct: u8) -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn mci_is_playing() -> bool {
        false
    }
}

pub use imp::{
    ensure_dir_all, is_audio_available, mci_is_playing, mci_pause, mci_play, mci_resume,
    mci_set_volume, mci_stop_and_close, resolve_game_dir, scan_audio_dir,
};
