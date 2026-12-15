//! Dual-engine `no_std` audio backend shared by Vicefy's phone player, custom radio deck,
//! and chase soundtrack.
//!
//! - **Primary engine**: Windows Media Foundation (`mfplat.dll` + `mfreadwrite.dll`) decoding
//!   MP3, WAV, FLAC, OGG, M4A, and direct HTTP/HTTPS audio streams into stereo PCM fed to
//!   `winmm.dll!waveOut`, with a lock-free real-time 1-pole low-pass muffling filter and
//!   click-free equal-power stereo panning on the audio worker thread.
//! - **Automatic fallback**: `winmm.dll!mciSendStringW` with stereo left/right volume control
//!   when Media Foundation is unavailable or cannot open a local MP3/WAV file.
//!
//! Zero static PE imports: every Windows DLL and symbol is resolved dynamically at runtime.

#![allow(dead_code)]

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::spatial::{SpatialDsp, FULL_RANGE_CUTOFF_HZ};

/// Narrow audio surface used by the chase soundtrack (so its tests can swap in a mock).
pub trait AudioOps {
    fn is_available(&self) -> bool;
    fn play(&mut self, path: &str, volume_pct: u8) -> core::result::Result<(), u32>;
    fn stop_and_close(&mut self);
    fn set_volume(&mut self, volume_pct: u8) -> core::result::Result<(), u32>;
    fn is_playing(&mut self) -> bool;
}

/// Real Windows audio backend implementing [`AudioOps`] for the chase soundtrack.
/// Always resets spatial DSP to full-range crisp stereo when playing chase music.
#[derive(Default)]
pub struct SystemAudio;

impl AudioOps for SystemAudio {
    fn is_available(&self) -> bool {
        is_available()
    }
    fn play(&mut self, path: &str, volume_pct: u8) -> core::result::Result<(), u32> {
        reset_spatial_dsp(volume_pct);
        play_source(path, volume_pct, 0, false)
    }
    fn stop_and_close(&mut self) {
        close();
    }
    fn set_volume(&mut self, volume_pct: u8) -> core::result::Result<(), u32> {
        reset_spatial_dsp(volume_pct);
        set_volume(volume_pct)
    }
    fn is_playing(&mut self) -> bool {
        is_playing()
    }
}

// --- Lock-free DSP & state atomics shared between game thread and audio worker ---

static DSP_GAIN_L: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f32
static DSP_GAIN_R: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f32
static DSP_CUTOFF_HZ: AtomicU32 = AtomicU32::new(0x469C_4000); // 20_000.0f32

static STATE_PLAYING: AtomicBool = AtomicBool::new(false);
static STATE_PAUSED: AtomicBool = AtomicBool::new(false);
static STATE_CONNECTING: AtomicBool = AtomicBool::new(false);
static STATE_ENDED: AtomicBool = AtomicBool::new(false);
static STATE_POS_MS: AtomicU64 = AtomicU64::new(0);
static STATE_DUR_MS: AtomicU64 = AtomicU64::new(0);
static STATE_LAST_ERR: AtomicU32 = AtomicU32::new(0);
static STATE_BACKEND: AtomicU32 = AtomicU32::new(0); // 0=uninit, 1=MF, 2=MCI, 3=unavail
static CMD_GEN: AtomicU32 = AtomicU32::new(0);

/// Sets live stereo gains (`0.0..=1.0`) and low-pass cutoff (`Hz`) lock-free from the game thread.
pub fn set_spatial_dsp(dsp: SpatialDsp) {
    DSP_GAIN_L.store(dsp.gain_l.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    DSP_GAIN_R.store(dsp.gain_r.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    DSP_CUTOFF_HZ.store(dsp.cutoff_hz.clamp(120.0, FULL_RANGE_CUTOFF_HZ).to_bits(), Ordering::Relaxed);
}

/// Resets DSP to full-range centered stereo at `volume_pct` (0..=100).
pub fn reset_spatial_dsp(volume_pct: u8) {
    set_spatial_dsp(SpatialDsp::full_range(volume_pct));
}

fn load_dsp() -> (f32, f32, f32) {
    let gl = f32::from_bits(DSP_GAIN_L.load(Ordering::Relaxed)).clamp(0.0, 1.0);
    let gr = f32::from_bits(DSP_GAIN_R.load(Ordering::Relaxed)).clamp(0.0, 1.0);
    let fc = f32::from_bits(DSP_CUTOFF_HZ.load(Ordering::Relaxed)).clamp(120.0, FULL_RANGE_CUTOFF_HZ);
    (gl, gr, fc)
}

pub fn backend_name() -> &'static str {
    match STATE_BACKEND.load(Ordering::Relaxed) {
        1 => "Media Foundation",
        2 => "MCI",
        3 => "Unavailable",
        _ => "Ready",
    }
}

pub fn duration_ms() -> u64 {
    STATE_DUR_MS.load(Ordering::Relaxed)
}

pub fn position_ms() -> u64 {
    STATE_POS_MS.load(Ordering::Relaxed)
}

pub fn is_connecting() -> bool {
    STATE_CONNECTING.load(Ordering::Relaxed)
}

pub fn last_error() -> u32 {
    STATE_LAST_ERR.load(Ordering::Relaxed)
}

pub fn consume_track_ended() -> bool {
    STATE_ENDED.swap(false, Ordering::AcqRel)
}

/// Converts mono/multi-channel `i16` PCM bytes into interleaved stereo `i16` samples.
pub fn normalize_pcm_to_stereo_i16(raw: &[u8], channels: u16, bits_per_sample: u16, out: &mut Vec<i16>) {
    out.clear();
    if channels == 0 || bits_per_sample == 0 {
        return;
    }
    match bits_per_sample {
        16 => {
            let ch = channels as usize;
            let frame_bytes = ch * 2;
            if frame_bytes == 0 {
                return;
            }
            let frames = raw.len() / frame_bytes;
            out.reserve(frames * 2);
            for f in 0..frames {
                let off = f * frame_bytes;
                let s0 = i16::from_le_bytes([raw[off], raw[off + 1]]);
                let s1 = if ch >= 2 {
                    i16::from_le_bytes([raw[off + 2], raw[off + 3]])
                } else {
                    s0
                };
                out.push(s0);
                out.push(s1);
            }
        }
        8 => {
            let ch = channels as usize;
            let frames = raw.len() / ch;
            out.reserve(frames * 2);
            for f in 0..frames {
                let off = f * ch;
                let s0 = ((raw[off] as i16) - 128) << 8;
                let s1 = if ch >= 2 { ((raw[off + 1] as i16) - 128) << 8 } else { s0 };
                out.push(s0);
                out.push(s1);
            }
        }
        32 => {
            let ch = channels as usize;
            let frame_bytes = ch * 4;
            let frames = raw.len() / frame_bytes;
            out.reserve(frames * 2);
            for f in 0..frames {
                let off = f * frame_bytes;
                let f0 = f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                let f1 = if ch >= 2 {
                    f32::from_le_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]])
                } else {
                    f0
                };
                out.push((f0.clamp(-1.0, 1.0) * 32767.0) as i16);
                out.push((f1.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
        }
        _ => {}
    }
}

/// Computes reconnect backoff delay (ms) for live HTTP/HTTPS radio streams.
pub fn stream_reconnect_backoff_ms(attempt: u32) -> u32 {
    match attempt {
        0 => 2_000,
        1 => 4_000,
        2 => 6_000,
        3 => 8_000,
        _ => 10_000,
    }
}

#[cfg(not(test))]
mod imp {
    use super::*;
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::{String, ToString};
    use crate::spatial::OnePoleLowPass;
    use core::ffi::c_void;
    use core::ptr;
    use viper_rt::sys::{self, Mutex, WidePath};

    const MAX_STREAM_RETRIES: u32 = 5;
    const RING_SLOTS: usize = 4;
    const SLOT_BYTES: usize = 8192; // 2048 stereo frames ~= 46 ms per buffer (~185 ms ring)
    const MCI_ALIAS: &str = "viper_vicefy_snd";

    enum WorkerCmd {
        Play { path: String, from_ms: u64, is_stream: bool },
        Pause,
        Resume,
        Stop,
        Shutdown,
    }

    static CMD_SLOT: Mutex<Option<WorkerCmd>> = Mutex::new(None);
    static WORKER_STARTED: AtomicBool = AtomicBool::new(false);
    static WORKER_ALIVE: AtomicBool = AtomicBool::new(false);
    static AVAIL_PROBED: AtomicBool = AtomicBool::new(false);
    static AVAIL_OK: AtomicBool = AtomicBool::new(false);

    // --- GUID & COM primitives (exact Windows SDK x64 ABI) ---

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    impl Guid {
        const fn from_u128(v: u128) -> Self {
            Self {
                data1: (v >> 96) as u32,
                data2: (v >> 80) as u16,
                data3: (v >> 64) as u16,
                data4: (v as u64).to_be_bytes(),
            }
        }
        const NULL: Self = Self::from_u128(0);
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PropVariant {
        vt: u16,
        r1: u16,
        r2: u16,
        r3: u16,
        val: u64,
        pad: u64,
    }

    impl PropVariant {
        const fn zeroed() -> Self {
            Self { vt: 0, r1: 0, r2: 0, r3: 0, val: 0, pad: 0 }
        }
        const fn i64(v: i64) -> Self {
            Self { vt: 20, r1: 0, r2: 0, r3: 0, val: v as u64, pad: 0 } // VT_I8 = 20
        }
    }

    // Verified from Windows SDK 10.0 / windows-0.62.2 MediaFoundation bindings.
    const MF_VERSION: u32 = 0x0002_0070; // 131184
    const MFSTARTUP_NOSOCKET: u32 = 1;
    const MF_SOURCE_READER_FIRST_AUDIO_STREAM: u32 = 0xFFFF_FFFD; // -3i32 as u32
    const MF_SOURCE_READER_ALL_STREAMS: u32 = 0xFFFF_FFFE; // -2i32 as u32
    const MF_SOURCE_READER_MEDIASOURCE: u32 = 0xFFFF_FFFF; // -1i32 as u32
    const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 2;
    const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 32;

    const MF_MT_MAJOR_TYPE: Guid = Guid::from_u128(0x48eba18e_f8c9_4687_bf11_0a74c9f96a8f);
    const MF_MT_SUBTYPE: Guid = Guid::from_u128(0xf7e34c9a_42e8_4714_b74b_cb29d72c35e5);
    const MF_MEDIA_TYPE_AUDIO: Guid = Guid::from_u128(0x73647561_0000_0010_8000_00aa00389b71);
    const MF_AUDIO_FORMAT_PCM: Guid = Guid::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
    const MF_MT_AUDIO_NUM_CHANNELS: Guid = Guid::from_u128(0x37e48bf5_645e_4c5b_89de_ada9e29b696a);
    const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = Guid::from_u128(0x5faeeae7_0290_4c31_9e8a_c534f68d9dba);
    const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = Guid::from_u128(0xf2deb57f_40fa_4764_aa33_ed4f2d1ff669);
    const MF_MT_AUDIO_BLOCK_ALIGNMENT: Guid = Guid::from_u128(0x322de230_9eeb_43bd_ab7a_ff412251541d);
    const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: Guid = Guid::from_u128(0x1aab75c8_cfef_451c_ab95_ac034b8e1731);
    const MF_PD_DURATION: Guid = Guid::from_u128(0x6c990d33_bb8e_477a_8598_0d5d96fcd88a);

    // Verified packed(1) layouts from Windows SDK mmsystem.h / mmreg.h.
    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct WaveFormatEx {
        format_tag: u16,
        channels: u16,
        samples_per_sec: u32,
        avg_bytes_per_sec: u32,
        block_align: u16,
        bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C, packed(1))]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const WHDR_DONE: u32 = 0x0000_0001;
    const WHDR_PREPARED: u32 = 0x0000_0002;
    const CALLBACK_NULL: u32 = 0;

    type FnCoInit = unsafe extern "system" fn(*mut c_void, u32) -> i32;
    type FnCoUninit = unsafe extern "system" fn();
    type FnMfStartup = unsafe extern "system" fn(u32, u32) -> i32;
    type FnMfShutdown = unsafe extern "system" fn() -> i32;
    type FnMfCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> i32;
    type FnMfCreateSourceReaderFromUrl = unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut c_void) -> i32;
    type FnWaveOutOpen = unsafe extern "system" fn(*mut *mut c_void, u32, *const WaveFormatEx, usize, usize, u32) -> u32;
    type FnWaveOutHdr = unsafe extern "system" fn(*mut c_void, *mut WaveHdr, u32) -> u32;
    type FnWaveOutSimple = unsafe extern "system" fn(*mut c_void) -> u32;
    type FnMciSendStringW = unsafe extern "system" fn(*const u16, *mut u16, u32, usize) -> u32;

    struct WinmmApi {
        mci_send: Option<FnMciSendStringW>,
        wave_open: Option<FnWaveOutOpen>,
        wave_prepare: Option<FnWaveOutHdr>,
        wave_write: Option<FnWaveOutHdr>,
        wave_unprepare: Option<FnWaveOutHdr>,
        wave_reset: Option<FnWaveOutSimple>,
        wave_close: Option<FnWaveOutSimple>,
        wave_pause: Option<FnWaveOutSimple>,
        wave_restart: Option<FnWaveOutSimple>,
    }

    struct MfApi {
        co_init: Option<FnCoInit>,
        co_uninit: Option<FnCoUninit>,
        mf_startup: FnMfStartup,
        mf_shutdown: FnMfShutdown,
        mf_create_media_type: FnMfCreateMediaType,
        mf_create_reader: FnMfCreateSourceReaderFromUrl,
    }

    fn load_dll(name: &str, ansi: &[u8]) -> Option<*const u8> {
        if let Some(m) = unsafe { viper::host::find_module(name) } {
            return Some(m);
        }
        let wp = WidePath::join(&[], name);
        sys::load_library(&wp, Some(ansi)).map(|a| a as *const u8)
    }

    unsafe fn sym<T: Copy>(base: *const u8, name: &str) -> Option<T> {
        let addr = viper::host::find_export(base, name)?;
        Some(core::mem::transmute_copy::<*const c_void, T>(&addr))
    }

    fn resolve_winmm() -> Option<WinmmApi> {
        let base = load_dll("winmm.dll", b"winmm.dll\0")?;
        unsafe {
            Some(WinmmApi {
                mci_send: sym(base, "mciSendStringW"),
                wave_open: sym(base, "waveOutOpen"),
                wave_prepare: sym(base, "waveOutPrepareHeader"),
                wave_write: sym(base, "waveOutWrite"),
                wave_unprepare: sym(base, "waveOutUnprepareHeader"),
                wave_reset: sym(base, "waveOutReset"),
                wave_close: sym(base, "waveOutClose"),
                wave_pause: sym(base, "waveOutPause"),
                wave_restart: sym(base, "waveOutRestart"),
            })
        }
    }

    fn resolve_mf() -> Option<MfApi> {
        let mfplat = load_dll("mfplat.dll", b"mfplat.dll\0")?;
        let mfrw = load_dll("mfreadwrite.dll", b"mfreadwrite.dll\0")?;
        let ole = load_dll("ole32.dll", b"ole32.dll\0");
        unsafe {
            Some(MfApi {
                co_init: ole.and_then(|b| sym(b, "CoInitializeEx")),
                co_uninit: ole.and_then(|b| sym(b, "CoUninitialize")),
                mf_startup: sym(mfplat, "MFStartup")?,
                mf_shutdown: sym(mfplat, "MFShutdown")?,
                mf_create_media_type: sym(mfplat, "MFCreateMediaType")?,
                mf_create_reader: sym(mfrw, "MFCreateSourceReaderFromURL")?,
            })
        }
    }

    #[inline]
    unsafe fn vtbl_slot(obj: *mut c_void, idx: usize) -> usize {
        let vtbl = *(obj as *const *const usize);
        *vtbl.add(idx)
    }

    unsafe fn com_release(obj: *mut c_void) {
        if !obj.is_null() {
            let f: unsafe extern "system" fn(*mut c_void) -> u32 = core::mem::transmute(vtbl_slot(obj, 2));
            f(obj);
        }
    }

    unsafe fn attr_set_guid(obj: *mut c_void, key: &Guid, val: &Guid) -> i32 {
        let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const Guid) -> i32 =
            core::mem::transmute(vtbl_slot(obj, 24));
        f(obj, key, val)
    }

    unsafe fn attr_set_u32(obj: *mut c_void, key: &Guid, val: u32) -> i32 {
        let f: unsafe extern "system" fn(*mut c_void, *const Guid, u32) -> i32 =
            core::mem::transmute(vtbl_slot(obj, 21));
        f(obj, key, val)
    }

    unsafe fn attr_get_u32(obj: *mut c_void, key: &Guid) -> Option<u32> {
        let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut u32) -> i32 =
            core::mem::transmute(vtbl_slot(obj, 7));
        let mut out = 0u32;
        if f(obj, key, &mut out) >= 0 { Some(out) } else { None }
    }

    unsafe fn sr_set_stream_selection(sr: *mut c_void, idx: u32, sel: i32) -> i32 {
        let f: unsafe extern "system" fn(*mut c_void, u32, i32) -> i32 =
            core::mem::transmute(vtbl_slot(sr, 4));
        f(sr, idx, sel)
    }

    unsafe fn sr_get_current_media_type(sr: *mut c_void, idx: u32) -> *mut c_void {
        let f: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            core::mem::transmute(vtbl_slot(sr, 6));
        let mut out = ptr::null_mut();
        if f(sr, idx, &mut out) >= 0 { out } else { ptr::null_mut() }
    }

    unsafe fn sr_set_current_media_type(sr: *mut c_void, idx: u32, mt: *mut c_void) -> i32 {
        let f: unsafe extern "system" fn(*mut c_void, u32, *const u32, *mut c_void) -> i32 =
            core::mem::transmute(vtbl_slot(sr, 7));
        f(sr, idx, ptr::null(), mt)
    }

    unsafe fn sr_set_position_ms(sr: *mut c_void, ms: u64) -> i32 {
        let f: unsafe extern "system" fn(*mut c_void, *const Guid, *const PropVariant) -> i32 =
            core::mem::transmute(vtbl_slot(sr, 8));
        let pv = PropVariant::i64((ms.saturating_mul(10_000)) as i64);
        f(sr, &Guid::NULL, &pv)
    }

    unsafe fn sr_read_sample(
        sr: *mut c_void,
        flags: &mut u32,
        timestamp_100ns: &mut i64,
        sample: &mut *mut c_void,
    ) -> i32 {
        let f: unsafe extern "system" fn(*mut c_void, u32, u32, *mut u32, *mut u32, *mut i64, *mut *mut c_void) -> i32 =
            core::mem::transmute(vtbl_slot(sr, 9));
        let mut actual_idx = 0u32;
        *flags = 0;
        *timestamp_100ns = 0;
        *sample = ptr::null_mut();
        f(sr, MF_SOURCE_READER_FIRST_AUDIO_STREAM, 0, &mut actual_idx, flags, timestamp_100ns, sample)
    }

    unsafe fn sr_get_duration_ms(sr: *mut c_void) -> u64 {
        let f: unsafe extern "system" fn(*mut c_void, u32, *const Guid, *mut PropVariant) -> i32 =
            core::mem::transmute(vtbl_slot(sr, 12));
        let mut pv = PropVariant::zeroed();
        if f(sr, MF_SOURCE_READER_MEDIASOURCE, &MF_PD_DURATION, &mut pv) >= 0 && (pv.vt == 21 || pv.vt == 20) {
            pv.val / 10_000
        } else {
            0
        }
    }

    unsafe fn sample_to_buffer(sample: *mut c_void) -> *mut c_void {
        let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            core::mem::transmute(vtbl_slot(sample, 41));
        let mut out = ptr::null_mut();
        if f(sample, &mut out) >= 0 { out } else { ptr::null_mut() }
    }

    unsafe fn buf_lock(buf: *mut c_void) -> Option<(*mut u8, u32)> {
        let f: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> i32 =
            core::mem::transmute(vtbl_slot(buf, 3));
        let mut data = ptr::null_mut();
        let mut cur = 0u32;
        let mut max = 0u32;
        if f(buf, &mut data, &mut max, &mut cur) >= 0 && !data.is_null() {
            Some((data, cur))
        } else {
            None
        }
    }

    unsafe fn buf_unlock(buf: *mut c_void) {
        let f: unsafe extern "system" fn(*mut c_void) -> i32 = core::mem::transmute(vtbl_slot(buf, 4));
        f(buf);
    }

    fn to_wide(s: &str) -> Vec<u16> {
        let mut w: Vec<u16> = s.encode_utf16().collect();
        w.push(0);
        w
    }

    // --- MCI fallback helpers (runs exclusively on the audio worker thread) ---

    fn mci_send(f: FnMciSendStringW, cmd: &str, out: Option<&mut [u16]>) -> u32 {
        let w = to_wide(cmd);
        let (ptr, len) = match out {
            Some(buf) => (buf.as_mut_ptr(), buf.len() as u32),
            None => (ptr::null_mut(), 0),
        };
        unsafe { f(w.as_ptr(), ptr, len, 0) }
    }

    fn mci_query(f: FnMciSendStringW, cmd: &str) -> Option<String> {
        let mut buf = [0u16; 128];
        if mci_send(f, cmd, Some(&mut buf)) != 0 {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }

    fn mci_apply_dsp(f: FnMciSendStringW, last_l: &mut u32, last_r: &mut u32) {
        let (gl, gr, _) = load_dsp();
        let vl = ((gl * 1000.0) as u32).min(1000);
        let vr = ((gr * 1000.0) as u32).min(1000);
        if vl != *last_l {
            let _ = mci_send(f, &format!("setaudio {MCI_ALIAS} left volume to {vl}"), None);
            *last_l = vl;
        }
        if vr != *last_r {
            let _ = mci_send(f, &format!("setaudio {MCI_ALIAS} right volume to {vr}"), None);
            *last_r = vr;
        }
    }

    fn run_mci_playback(f: FnMciSendStringW, path: &str, from_ms: u64, cur_gen: &mut u32) -> bool {
        let _ = mci_send(f, &format!("close {MCI_ALIAS}"), None);
        let open_cmd = format!("open \"{path}\" type mpegvideo alias {MCI_ALIAS}");
        let err = mci_send(f, &open_cmd, None);
        if err != 0 {
            STATE_LAST_ERR.store(err, Ordering::Relaxed);
            return false;
        }
        STATE_BACKEND.store(2, Ordering::Relaxed);
        let _ = mci_send(f, &format!("set {MCI_ALIAS} time format milliseconds"), None);
        if let Some(len_s) = mci_query(f, &format!("status {MCI_ALIAS} length")) {
            if let Ok(ms) = len_s.trim().parse::<u64>() {
                STATE_DUR_MS.store(ms, Ordering::Relaxed);
            }
        }
        let mut last_l = u32::MAX;
        let mut last_r = u32::MAX;
        mci_apply_dsp(f, &mut last_l, &mut last_r);

        let play_cmd = if from_ms > 0 {
            format!("play {MCI_ALIAS} from {from_ms}")
        } else {
            format!("play {MCI_ALIAS}")
        };
        let err = mci_send(f, &play_cmd, None);
        if err != 0 {
            let _ = mci_send(f, &format!("close {MCI_ALIAS}"), None);
            STATE_LAST_ERR.store(err, Ordering::Relaxed);
            return false;
        }
        STATE_PLAYING.store(true, Ordering::Release);
        STATE_PAUSED.store(false, Ordering::Release);
        STATE_CONNECTING.store(false, Ordering::Release);

        let mut poll_div = 0u32;
        let mut paused = false;
        let mut finished_naturally = false;
        loop {
            let latest = CMD_GEN.load(Ordering::Acquire);
            if latest != *cur_gen {
                let cmd = CMD_SLOT.lock().take();
                match cmd {
                    Some(WorkerCmd::Pause) => {
                        *cur_gen = latest;
                        let _ = mci_send(f, &format!("pause {MCI_ALIAS}"), None);
                        paused = true;
                        STATE_PAUSED.store(true, Ordering::Release);
                        STATE_PLAYING.store(false, Ordering::Release);
                        if !mci_wait_while_paused(f, &mut paused, cur_gen) {
                            break;
                        }
                        continue;
                    }
                    Some(WorkerCmd::Resume) => {
                        *cur_gen = latest;
                        if paused {
                            let _ = mci_send(f, &format!("resume {MCI_ALIAS}"), None);
                            paused = false;
                            STATE_PAUSED.store(false, Ordering::Release);
                            STATE_PLAYING.store(true, Ordering::Release);
                        }
                        continue;
                    }
                    Some(other) => {
                        *CMD_SLOT.lock() = Some(other);
                        break;
                    }
                    None => break,
                }
            }
            mci_apply_dsp(f, &mut last_l, &mut last_r);
            poll_div = poll_div.wrapping_add(1);
            if poll_div % 8 == 0 {
                if let Some(pos) = mci_query(f, &format!("status {MCI_ALIAS} position")) {
                    if let Ok(ms) = pos.trim().parse::<u64>() {
                        STATE_POS_MS.store(ms, Ordering::Relaxed);
                    }
                }
                let mode = mci_query(f, &format!("status {MCI_ALIAS} mode"));
                if !mode.as_deref().is_some_and(|m| m.trim().eq_ignore_ascii_case("playing")) {
                    finished_naturally = true;
                    break;
                }
            }
            sys::sleep_ms(25);
        }

        let _ = mci_send(f, &format!("stop {MCI_ALIAS}"), None);
        let _ = mci_send(f, &format!("close {MCI_ALIAS}"), None);
        STATE_PLAYING.store(false, Ordering::Release);
        STATE_PAUSED.store(false, Ordering::Release);
        if finished_naturally {
            STATE_ENDED.store(true, Ordering::Release);
        }
        true
    }

    fn mci_wait_while_paused(f: FnMciSendStringW, paused: &mut bool, cur_gen: &mut u32) -> bool {
        while *paused {
            sys::sleep_ms(25);
            let latest = CMD_GEN.load(Ordering::Acquire);
            if latest == *cur_gen {
                continue;
            }
            let cmd = CMD_SLOT.lock().take();
            match cmd {
                Some(WorkerCmd::Resume) => {
                    *cur_gen = latest;
                    let _ = mci_send(f, &format!("resume {MCI_ALIAS}"), None);
                    *paused = false;
                    STATE_PAUSED.store(false, Ordering::Release);
                    STATE_PLAYING.store(true, Ordering::Release);
                    return true;
                }
                Some(WorkerCmd::Pause) => {
                    *cur_gen = latest;
                }
                Some(other) => {
                    *CMD_SLOT.lock() = Some(other);
                    return false;
                }
                None => return false,
            }
        }
        true
    }

    // --- Media Foundation + waveOut PCM streaming engine ---

    struct WaveRing {
        hwo: *mut c_void,
        bufs: Vec<Box<[u8; SLOT_BYTES]>>,
        hdrs: Vec<Box<WaveHdr>>,
        prepared: [bool; RING_SLOTS],
        next_slot: usize,
        wave_prepare: FnWaveOutHdr,
        wave_write: FnWaveOutHdr,
        wave_unprepare: FnWaveOutHdr,
        wave_reset: FnWaveOutSimple,
        wave_close: FnWaveOutSimple,
        wave_pause: FnWaveOutSimple,
        wave_restart: FnWaveOutSimple,
    }

    impl WaveRing {
        fn open(winmm: &WinmmApi, sample_rate: u32) -> Option<Self> {
            let wave_open = winmm.wave_open?;
            let wave_prepare = winmm.wave_prepare?;
            let wave_write = winmm.wave_write?;
            let wave_unprepare = winmm.wave_unprepare?;
            let wave_reset = winmm.wave_reset?;
            let wave_close = winmm.wave_close?;
            let wave_pause = winmm.wave_pause?;
            let wave_restart = winmm.wave_restart?;

            let sr = sample_rate.clamp(8_000, 192_000);
            let wfx = WaveFormatEx {
                format_tag: WAVE_FORMAT_PCM,
                channels: 2,
                samples_per_sec: sr,
                avg_bytes_per_sec: sr * 4,
                block_align: 4,
                bits_per_sample: 16,
                cb_size: 0,
            };
            let mut hwo = ptr::null_mut();
            let rc = unsafe { wave_open(&mut hwo, WAVE_MAPPER, &wfx, 0, 0, CALLBACK_NULL) };
            if rc != 0 || hwo.is_null() {
                return None;
            }
            let mut bufs = Vec::with_capacity(RING_SLOTS);
            let mut hdrs = Vec::with_capacity(RING_SLOTS);
            for _ in 0..RING_SLOTS {
                let mut b = Box::new([0u8; SLOT_BYTES]);
                let data_ptr = b.as_mut_ptr();
                bufs.push(b);
                hdrs.push(Box::new(WaveHdr {
                    lp_data: data_ptr,
                    dw_buffer_length: 0,
                    dw_bytes_recorded: 0,
                    dw_user: 0,
                    dw_flags: WHDR_DONE,
                    dw_loops: 0,
                    lp_next: ptr::null_mut(),
                    reserved: 0,
                }));
            }
            Some(Self {
                hwo,
                bufs,
                hdrs,
                prepared: [false; RING_SLOTS],
                next_slot: 0,
                wave_prepare,
                wave_write,
                wave_unprepare,
                wave_reset,
                wave_close,
                wave_pause,
                wave_restart,
            })
        }

        fn submit_bytes(&mut self, bytes: &[u8], gen_check: &mut u32) -> bool {
            let mut offset = 0usize;
            while offset < bytes.len() {
                let chunk = (bytes.len() - offset).min(SLOT_BYTES);
                let slot = self.next_slot;

                // Wait for this ring slot to finish playback while staying responsive to commands.
                loop {
                    if !poll_active_commands(self, gen_check) {
                        return false;
                    }
                    let flags = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(self.hdrs[slot].dw_flags)) };
                    if !self.prepared[slot] || (flags & WHDR_DONE) != 0 {
                        break;
                    }
                    sys::sleep_ms(4);
                }

                let hdr_ptr = &mut *self.hdrs[slot] as *mut WaveHdr;
                if self.prepared[slot] {
                    unsafe { (self.wave_unprepare)(self.hwo, hdr_ptr, core::mem::size_of::<WaveHdr>() as u32) };
                    self.prepared[slot] = false;
                }

                self.bufs[slot][..chunk].copy_from_slice(&bytes[offset..offset + chunk]);
                unsafe {
                    core::ptr::write_unaligned(core::ptr::addr_of_mut!((*hdr_ptr).lp_data), self.bufs[slot].as_mut_ptr());
                    core::ptr::write_unaligned(core::ptr::addr_of_mut!((*hdr_ptr).dw_buffer_length), chunk as u32);
                    core::ptr::write_unaligned(core::ptr::addr_of_mut!((*hdr_ptr).dw_flags), 0);
                }

                if unsafe { (self.wave_prepare)(self.hwo, hdr_ptr, core::mem::size_of::<WaveHdr>() as u32) } != 0 {
                    return false;
                }
                self.prepared[slot] = true;
                if unsafe { (self.wave_write)(self.hwo, hdr_ptr, core::mem::size_of::<WaveHdr>() as u32) } != 0 {
                    return false;
                }

                self.next_slot = (self.next_slot + 1) % RING_SLOTS;
                offset += chunk;
            }
            true
        }

        fn drain(&mut self, gen_check: &mut u32) -> bool {
            loop {
                if !poll_active_commands(self, gen_check) {
                    return false;
                }
                let mut any_busy = false;
                for slot in 0..RING_SLOTS {
                    if self.prepared[slot] {
                        let flags = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(self.hdrs[slot].dw_flags)) };
                        if (flags & WHDR_DONE) == 0 {
                            any_busy = true;
                            break;
                        }
                    }
                }
                if !any_busy {
                    return true;
                }
                sys::sleep_ms(8);
            }
        }
    }

    impl Drop for WaveRing {
        fn drop(&mut self) {
            unsafe {
                (self.wave_reset)(self.hwo);
                for slot in 0..RING_SLOTS {
                    let hdr_ptr = &mut *self.hdrs[slot] as *mut WaveHdr;
                    let flags = core::ptr::read_unaligned(core::ptr::addr_of!((*hdr_ptr).dw_flags));
                    if self.prepared[slot] || (flags & WHDR_PREPARED) != 0 {
                        (self.wave_unprepare)(self.hwo, hdr_ptr, core::mem::size_of::<WaveHdr>() as u32);
                    }
                }
                (self.wave_close)(self.hwo);
            }
        }
    }

    /// Checks whether a new command arrived; handles Pause/Resume in place and returns `false`
    /// if the current track should stop immediately (Stop / Play / Shutdown).
    fn poll_active_commands(ring: &WaveRing, cur_gen: &mut u32) -> bool {
        let latest = CMD_GEN.load(Ordering::Acquire);
        if latest == *cur_gen {
            return true;
        }
        let cmd = CMD_SLOT.lock().take();
        match cmd {
            Some(WorkerCmd::Pause) => {
                *cur_gen = latest;
                unsafe { (ring.wave_pause)(ring.hwo) };
                STATE_PAUSED.store(true, Ordering::Release);
                STATE_PLAYING.store(false, Ordering::Release);
                loop {
                    sys::sleep_ms(20);
                    let g2 = CMD_GEN.load(Ordering::Acquire);
                    if g2 == *cur_gen {
                        continue;
                    }
                    let next = CMD_SLOT.lock().take();
                    match next {
                        Some(WorkerCmd::Resume) => {
                            *cur_gen = g2;
                            unsafe { (ring.wave_restart)(ring.hwo) };
                            STATE_PAUSED.store(false, Ordering::Release);
                            STATE_PLAYING.store(true, Ordering::Release);
                            return true;
                        }
                        Some(WorkerCmd::Pause) => {
                            *cur_gen = g2;
                        }
                        Some(other) => {
                            *CMD_SLOT.lock() = Some(other);
                            return false;
                        }
                        None => return false,
                    }
                }
            }
            Some(WorkerCmd::Resume) => {
                *cur_gen = latest;
                unsafe { (ring.wave_restart)(ring.hwo) };
                STATE_PAUSED.store(false, Ordering::Release);
                STATE_PLAYING.store(true, Ordering::Release);
                true
            }
            Some(other) => {
                *CMD_SLOT.lock() = Some(other);
                false
            }
            None => false,
        }
    }

    enum MfOutcome {
        OpenFailed(u32),
        Interrupted,
        EndedNaturally,
        StreamError(u32),
    }

    fn run_mf_once(mf: &MfApi, winmm: &WinmmApi, path: &str, from_ms: u64, is_stream: bool, cur_gen: &mut u32) -> MfOutcome {
        STATE_CONNECTING.store(is_stream, Ordering::Release);
        let wide = to_wide(path);
        let mut reader = ptr::null_mut();
        let hr = unsafe { (mf.mf_create_reader)(wide.as_ptr(), ptr::null_mut(), &mut reader) };
        if hr < 0 || reader.is_null() {
            STATE_CONNECTING.store(false, Ordering::Release);
            return MfOutcome::OpenFailed(hr as u32);
        }

        // Configure reader: first audio stream only, uncompressed PCM output.
        unsafe {
            let _ = sr_set_stream_selection(reader, MF_SOURCE_READER_ALL_STREAMS, 0);
            let _ = sr_set_stream_selection(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM, 1);

            let mut partial = ptr::null_mut();
            if (mf.mf_create_media_type)(&mut partial) >= 0 && !partial.is_null() {
                let _ = attr_set_guid(partial, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
                let _ = attr_set_guid(partial, &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_PCM);
                let _ = attr_set_u32(partial, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                let _ = attr_set_u32(partial, &MF_MT_AUDIO_NUM_CHANNELS, 2);
                let _ = attr_set_u32(partial, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 44_100);
                let _ = attr_set_u32(partial, &MF_MT_AUDIO_BLOCK_ALIGNMENT, 4);
                let _ = attr_set_u32(partial, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 176_400);
                let hr_set = sr_set_current_media_type(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM, partial);
                if hr_set < 0 {
                    // Fallback partial type with only Audio + PCM (let MF pick native rate/channels).
                    let mut simple = ptr::null_mut();
                    if (mf.mf_create_media_type)(&mut simple) >= 0 && !simple.is_null() {
                        let _ = attr_set_guid(simple, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO);
                        let _ = attr_set_guid(simple, &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_PCM);
                        let _ = sr_set_current_media_type(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM, simple);
                        com_release(simple);
                    }
                }
                com_release(partial);
            }
        }

        // Read actual negotiated PCM format.
        let (mut sample_rate, mut channels, mut bits) = (44_100u32, 2u16, 16u16);
        unsafe {
            let cur_mt = sr_get_current_media_type(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM);
            if !cur_mt.is_null() {
                if let Some(sr) = attr_get_u32(cur_mt, &MF_MT_AUDIO_SAMPLES_PER_SECOND) {
                    if (8_000..=192_000).contains(&sr) {
                        sample_rate = sr;
                    }
                }
                if let Some(ch) = attr_get_u32(cur_mt, &MF_MT_AUDIO_NUM_CHANNELS) {
                    if (1..=8).contains(&ch) {
                        channels = ch as u16;
                    }
                }
                if let Some(bps) = attr_get_u32(cur_mt, &MF_MT_AUDIO_BITS_PER_SAMPLE) {
                    if bps == 8 || bps == 16 || bps == 32 {
                        bits = bps as u16;
                    }
                }
                com_release(cur_mt);
            }
            if !is_stream {
                let dur = sr_get_duration_ms(reader);
                STATE_DUR_MS.store(dur, Ordering::Relaxed);
                if from_ms > 0 {
                    let target = if dur > 2_000 { from_ms.min(dur - 1_000) } else { from_ms };
                    let _ = sr_set_position_ms(reader, target);
                    STATE_POS_MS.store(target, Ordering::Relaxed);
                }
            } else {
                STATE_DUR_MS.store(0, Ordering::Relaxed);
            }
        }

        let Some(mut ring) = WaveRing::open(winmm, sample_rate) else {
            unsafe { com_release(reader) };
            STATE_CONNECTING.store(false, Ordering::Release);
            return MfOutcome::OpenFailed(0xE000_0001);
        };

        STATE_BACKEND.store(1, Ordering::Relaxed);
        STATE_CONNECTING.store(false, Ordering::Release);
        STATE_PLAYING.store(true, Ordering::Release);
        STATE_PAUSED.store(false, Ordering::Release);
        STATE_LAST_ERR.store(0, Ordering::Relaxed);

        let mut filter = OnePoleLowPass::new();
        let mut stereo_pcm: Vec<i16> = Vec::with_capacity(4096);
        let mut out_bytes: Vec<u8> = Vec::with_capacity(8192);
        let outcome;

        loop {
            if !poll_active_commands(&ring, cur_gen) {
                outcome = MfOutcome::Interrupted;
                break;
            }

            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample = ptr::null_mut();
            let hr_read = unsafe { sr_read_sample(reader, &mut flags, &mut ts, &mut sample) };
            if hr_read < 0 {
                if !sample.is_null() {
                    unsafe { com_release(sample) };
                }
                outcome = if is_stream { MfOutcome::StreamError(hr_read as u32) } else { MfOutcome::EndedNaturally };
                break;
            }

            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED) != 0 {
                unsafe {
                    let mt = sr_get_current_media_type(reader, MF_SOURCE_READER_FIRST_AUDIO_STREAM);
                    if !mt.is_null() {
                        if let Some(ch) = attr_get_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS) {
                            if (1..=8).contains(&ch) { channels = ch as u16; }
                        }
                        if let Some(bps) = attr_get_u32(mt, &MF_MT_AUDIO_BITS_PER_SAMPLE) {
                            if bps == 8 || bps == 16 || bps == 32 { bits = bps as u16; }
                        }
                        com_release(mt);
                    }
                }
            }

            if ts >= 0 {
                STATE_POS_MS.store((ts as u64) / 10_000, Ordering::Relaxed);
            }

            if !sample.is_null() {
                unsafe {
                    let buf = sample_to_buffer(sample);
                    if !buf.is_null() {
                        if let Some((ptr, len)) = buf_lock(buf) {
                            if len > 0 {
                                let raw = core::slice::from_raw_parts(ptr, len as usize);
                                normalize_pcm_to_stereo_i16(raw, channels, bits, &mut stereo_pcm);
                                let (gl, gr, fc) = load_dsp();
                                filter.process_i16_stereo(&mut stereo_pcm, sample_rate, gl, gr, fc);
                                out_bytes.clear();
                                out_bytes.reserve(stereo_pcm.len() * 2);
                                for &s in &stereo_pcm {
                                    out_bytes.extend_from_slice(&s.to_le_bytes());
                                }
                            } else {
                                out_bytes.clear();
                            }
                            buf_unlock(buf);
                        }
                        com_release(buf);
                    }
                    com_release(sample);
                }

                if !out_bytes.is_empty() && !ring.submit_bytes(&out_bytes, cur_gen) {
                    outcome = MfOutcome::Interrupted;
                    break;
                }
            }

            if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
                let _ = ring.drain(cur_gen);
                outcome = if is_stream { MfOutcome::StreamError(0) } else { MfOutcome::EndedNaturally };
                break;
            }
        }

        drop(ring);
        unsafe { com_release(reader) };
        STATE_PLAYING.store(false, Ordering::Release);
        STATE_PAUSED.store(false, Ordering::Release);
        STATE_CONNECTING.store(false, Ordering::Release);
        outcome
    }

    fn sleep_interruptible(ms: u32, cur_gen: u32) -> bool {
        let mut left = ms;
        while left > 0 {
            if CMD_GEN.load(Ordering::Acquire) != cur_gen {
                return false;
            }
            let step = left.min(40);
            sys::sleep_ms(step);
            left -= step;
        }
        CMD_GEN.load(Ordering::Acquire) == cur_gen
    }

    unsafe extern "system" fn worker_main(_arg: *mut c_void) -> u32 {
        WORKER_ALIVE.store(true, Ordering::Release);

        let winmm = resolve_winmm();
        let mf = resolve_mf();
        let mut co_inited = false;
        let mut mf_inited = false;

        if let Some(ref m) = mf {
            if let Some(co_init) = m.co_init {
                let hr = co_init(ptr::null_mut(), 0); // COINIT_MULTITHREADED
                co_inited = hr >= 0;
            }
            if (m.mf_startup)(MF_VERSION, MFSTARTUP_NOSOCKET) >= 0 {
                mf_inited = true;
            }
        }

        loop {
            let cmd = CMD_SLOT.lock().take();
            let Some(cmd) = cmd else {
                sys::sleep_ms(15);
                continue;
            };
            let mut cur_gen = CMD_GEN.load(Ordering::Acquire);

            match cmd {
                WorkerCmd::Play { path, from_ms, is_stream } => {
                    let mut handled = false;

                    if mf_inited {
                        if let (Some(ref m), Some(ref w)) = (&mf, &winmm) {
                            if is_stream {
                                handled = true;
                                for attempt in 0..=MAX_STREAM_RETRIES {
                                    match run_mf_once(m, w, &path, 0, true, &mut cur_gen) {
                                        MfOutcome::Interrupted => break,
                                        MfOutcome::EndedNaturally => {
                                            STATE_ENDED.store(true, Ordering::Release);
                                            break;
                                        }
                                        MfOutcome::OpenFailed(code) | MfOutcome::StreamError(code) => {
                                            STATE_LAST_ERR.store(code, Ordering::Relaxed);
                                            if attempt == MAX_STREAM_RETRIES {
                                                viper::log!("vicefy: stream offline after retries ({path}, err 0x{code:08x})");
                                                STATE_ENDED.store(true, Ordering::Release);
                                                break;
                                            }
                                            let wait = stream_reconnect_backoff_ms(attempt);
                                            viper::log!("vicefy: stream reconnect {}/{MAX_STREAM_RETRIES} in {}s", attempt + 1, wait / 1000);
                                            if !sleep_interruptible(wait, cur_gen) {
                                                break;
                                            }
                                        }
                                    }
                                }
                            } else {
                                match run_mf_once(m, w, &path, from_ms, false, &mut cur_gen) {
                                    MfOutcome::Interrupted => { handled = true; }
                                    MfOutcome::EndedNaturally => {
                                        handled = true;
                                        STATE_ENDED.store(true, Ordering::Release);
                                    }
                                    MfOutcome::OpenFailed(_) | MfOutcome::StreamError(_) => {
                                        // Fall through to MCI fallback for local files.
                                    }
                                }
                            }
                        }
                    }

                    if !handled && !is_stream {
                        if let Some(mci) = winmm.as_ref().and_then(|w| w.mci_send) {
                            if !run_mci_playback(mci, &path, from_ms, &mut cur_gen) {
                                STATE_ENDED.store(true, Ordering::Release);
                            }
                        } else {
                            STATE_PLAYING.store(false, Ordering::Release);
                            STATE_ENDED.store(true, Ordering::Release);
                        }
                    } else if !handled && is_stream {
                        STATE_LAST_ERR.store(0xE000_0002, Ordering::Relaxed);
                        STATE_PLAYING.store(false, Ordering::Release);
                        STATE_ENDED.store(true, Ordering::Release);
                    }
                }
                WorkerCmd::Pause | WorkerCmd::Resume | WorkerCmd::Stop => {
                    STATE_PLAYING.store(false, Ordering::Release);
                    STATE_PAUSED.store(false, Ordering::Release);
                    STATE_CONNECTING.store(false, Ordering::Release);
                }
                WorkerCmd::Shutdown => {
                    STATE_PLAYING.store(false, Ordering::Release);
                    STATE_PAUSED.store(false, Ordering::Release);
                    STATE_CONNECTING.store(false, Ordering::Release);
                    break;
                }
            }
        }

        if mf_inited {
            if let Some(ref m) = mf {
                let _ = (m.mf_shutdown)();
            }
        }
        if co_inited {
            if let Some(co_uninit) = mf.as_ref().and_then(|m| m.co_uninit) {
                co_uninit();
            }
        }
        WORKER_ALIVE.store(false, Ordering::Release);
        0
    }

    fn ensure_worker() -> bool {
        if WORKER_STARTED.load(Ordering::Acquire) {
            return true;
        }
        if !is_available() {
            return false;
        }
        if WORKER_STARTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            if !unsafe { sys::spawn_thread(worker_main, ptr::null_mut()) } {
                WORKER_STARTED.store(false, Ordering::Release);
                return false;
            }
        }
        true
    }

    fn push_cmd(cmd: WorkerCmd) {
        *CMD_SLOT.lock() = Some(cmd);
        CMD_GEN.fetch_add(1, Ordering::AcqRel);
    }

    pub fn is_available() -> bool {
        if AVAIL_PROBED.load(Ordering::Acquire) {
            return AVAIL_OK.load(Ordering::Relaxed);
        }
        let ok = resolve_winmm().is_some_and(|w| w.wave_open.is_some() || w.mci_send.is_some());
        if !ok {
            STATE_BACKEND.store(3, Ordering::Relaxed);
        }
        AVAIL_OK.store(ok, Ordering::Relaxed);
        AVAIL_PROBED.store(true, Ordering::Release);
        ok
    }

    pub fn play_source(path_or_url: &str, volume_pct: u8, from_ms: u64, is_stream: bool) -> core::result::Result<(), u32> {
        if path_or_url.is_empty() || path_or_url.contains('"') {
            return Err(1);
        }
        if !ensure_worker() {
            return Err(2);
        }
        // Only overwrite spatial DSP if full-range volume is requested via initial play;
        // callers wanting spatial DSP immediately call `set_spatial_dsp` right after.
        let _ = volume_pct;
        STATE_ENDED.store(false, Ordering::Release);
        STATE_LAST_ERR.store(0, Ordering::Relaxed);
        STATE_POS_MS.store(if is_stream { 0 } else { from_ms }, Ordering::Relaxed);
        STATE_DUR_MS.store(0, Ordering::Relaxed);
        STATE_PLAYING.store(true, Ordering::Release);
        STATE_PAUSED.store(false, Ordering::Release);
        STATE_CONNECTING.store(is_stream, Ordering::Release);

        push_cmd(WorkerCmd::Play {
            path: path_or_url.to_string(),
            from_ms: if is_stream { 0 } else { from_ms },
            is_stream,
        });
        Ok(())
    }

    pub fn set_volume(volume_pct: u8) -> core::result::Result<(), u32> {
        reset_spatial_dsp(volume_pct);
        Ok(())
    }

    pub fn pause() {
        if WORKER_STARTED.load(Ordering::Acquire) {
            STATE_PLAYING.store(false, Ordering::Release);
            STATE_PAUSED.store(true, Ordering::Release);
            push_cmd(WorkerCmd::Pause);
        }
    }

    pub fn resume() {
        if WORKER_STARTED.load(Ordering::Acquire) {
            STATE_PAUSED.store(false, Ordering::Release);
            STATE_PLAYING.store(true, Ordering::Release);
            push_cmd(WorkerCmd::Resume);
        }
    }

    pub fn close() {
        STATE_PLAYING.store(false, Ordering::Release);
        STATE_PAUSED.store(false, Ordering::Release);
        STATE_CONNECTING.store(false, Ordering::Release);
        STATE_ENDED.store(false, Ordering::Release);
        if WORKER_STARTED.load(Ordering::Acquire) {
            push_cmd(WorkerCmd::Stop);
        }
    }

    pub fn shutdown() {
        STATE_PLAYING.store(false, Ordering::Release);
        STATE_PAUSED.store(false, Ordering::Release);
        STATE_CONNECTING.store(false, Ordering::Release);
        if WORKER_STARTED.load(Ordering::Acquire) {
            push_cmd(WorkerCmd::Shutdown);
            // Wait briefly for waveOutClose / MFShutdown so unload is clean.
            for _ in 0..25 {
                if !WORKER_ALIVE.load(Ordering::Acquire) {
                    break;
                }
                sys::sleep_ms(10);
            }
            WORKER_STARTED.store(false, Ordering::Release);
        }
    }

    pub fn is_playing() -> bool {
        STATE_PLAYING.load(Ordering::Acquire) || STATE_CONNECTING.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod imp {
    pub fn is_available() -> bool { false }
    pub fn play_source(_path: &str, _volume_pct: u8, _from_ms: u64, _is_stream: bool) -> core::result::Result<(), u32> { Err(1) }
    pub fn set_volume(_volume_pct: u8) -> core::result::Result<(), u32> { Ok(()) }
    pub fn pause() {}
    pub fn resume() {}
    pub fn close() {}
    pub fn shutdown() {}
    pub fn is_playing() -> bool { false }
}

pub use imp::{close, is_available, is_playing, pause, play_source, resume, set_volume, shutdown};

/// Convenience wrapper for playing a local file from a millisecond offset.
pub fn play_from(path: &str, volume_pct: u8, from_ms: u64) -> core::result::Result<(), u32> {
    play_source(path, volume_pct, from_ms, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn mono_16bit_upmixes_cleanly_to_stereo() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&1234i16.to_le_bytes());
        raw.extend_from_slice(&(-5678i16).to_le_bytes());
        let mut out = Vec::new();
        normalize_pcm_to_stereo_i16(&raw, 1, 16, &mut out);
        assert_eq!(out, vec![1234, 1234, -5678, -5678]);
    }

    #[test]
    fn float32_stereo_converts_with_clamping() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&0.5f32.to_le_bytes());
        raw.extend_from_slice(&(-1.5f32).to_le_bytes());
        let mut out = Vec::new();
        normalize_pcm_to_stereo_i16(&raw, 2, 32, &mut out);
        assert_eq!(out[0], 16383);
        assert_eq!(out[1], -32767);
    }

    #[test]
    fn reconnect_backoff_scales_and_caps() {
        assert_eq!(stream_reconnect_backoff_ms(0), 2_000);
        assert_eq!(stream_reconnect_backoff_ms(1), 4_000);
        assert_eq!(stream_reconnect_backoff_ms(4), 10_000);
        assert_eq!(stream_reconnect_backoff_ms(20), 10_000);
    }
}
