//! The one audio player: Windows MCI (`winmm.dll!mciSendStringW`) on a dedicated thread.
//!
//! MCI device aliases belong to the thread that opened them, so every command runs on the same
//! worker thread. There is one alias, so only one local file ever plays: the phone player and the
//! chase soundtrack take turns (the chase has priority, see `App` in `lib.rs`).

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod imp {
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;
    use core::cell::UnsafeCell;
    use core::ffi::c_void;
    use core::sync::atomic::{fence, AtomicBool, AtomicU8, Ordering};

    const ALIAS: &str = "viper_vicefy";
    const WAIT_OBJECT_0: u32 = 0;
    const INFINITE: u32 = 0xFFFF_FFFF;
    const WORKER_TIMEOUT_MS: u32 = 10_000;

    type Handle = *mut c_void;
    type ThreadProc = unsafe extern "system" fn(*mut c_void) -> u32;
    type FnCreateThread = unsafe extern "system" fn(*mut c_void, usize, ThreadProc, *mut c_void, u32, *mut u32) -> Handle;
    type FnCreateEventW = unsafe extern "system" fn(*mut c_void, i32, i32, *const u16) -> Handle;
    type FnSetEvent = unsafe extern "system" fn(Handle) -> i32;
    type FnWaitForSingleObject = unsafe extern "system" fn(Handle, u32) -> u32;
    type FnCloseHandle = unsafe extern "system" fn(Handle) -> i32;
    type FnMciSendStringW = unsafe extern "system" fn(*const u16, *mut u16, u32, *mut c_void) -> u32;

    #[derive(Clone, Copy)]
    struct Api {
        create_thread: FnCreateThread,
        create_event: FnCreateEventW,
        set_event: FnSetEvent,
        wait: FnWaitForSingleObject,
        close_handle: FnCloseHandle,
        mci: Option<FnMciSendStringW>,
    }

    struct Cell<T>(UnsafeCell<T>);
    unsafe impl<T> Sync for Cell<T> {}

    // 0 = unresolved, 1 = resolving, 2 = ready, 3 = failed
    static API_STATE: AtomicU8 = AtomicU8::new(0);
    static API: Cell<Option<Api>> = Cell(UnsafeCell::new(None));

    unsafe fn kernel(name: &str) -> Option<*const c_void> {
        viper::host::resolve_proc("kernelbase.dll", name).or_else(|| viper::host::resolve_proc("kernel32.dll", name))
    }

    unsafe fn resolve() -> Option<Api> {
        use core::mem::transmute;
        let winmm = viper::host::find_module("winmm.dll").or_else(|| {
            let path = viper_rt::sys::WidePath::join(&[], "winmm.dll");
            viper_rt::sys::load_library(&path, Some(b"winmm.dll")).map(|b| b as *const u8)
        });
        Some(Api {
            create_thread: transmute::<*const c_void, FnCreateThread>(kernel("CreateThread")?),
            create_event: transmute::<*const c_void, FnCreateEventW>(kernel("CreateEventW")?),
            set_event: transmute::<*const c_void, FnSetEvent>(kernel("SetEvent")?),
            wait: transmute::<*const c_void, FnWaitForSingleObject>(kernel("WaitForSingleObject")?),
            close_handle: transmute::<*const c_void, FnCloseHandle>(kernel("CloseHandle")?),
            mci: winmm
                .and_then(|base| viper::host::find_export(base, "mciSendStringW"))
                .map(|p| transmute::<*const c_void, FnMciSendStringW>(p)),
        })
    }

    fn api() -> Option<Api> {
        loop {
            match API_STATE.load(Ordering::Acquire) {
                2 => return unsafe { *API.0.get() },
                3 => return None,
                0 if API_STATE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok() => {
                    let resolved = unsafe { resolve() };
                    unsafe { *API.0.get() = resolved };
                    API_STATE.store(if resolved.is_some() { 2 } else { 3 }, Ordering::Release);
                    return resolved;
                }
                _ => core::hint::spin_loop(),
            }
        }
    }

    pub fn is_available() -> bool {
        api().is_some_and(|a| a.mci.is_some())
    }

    // --- On the worker thread ------------------------------------------------------------------

    fn mci(cmd: &str) -> core::result::Result<String, u32> {
        let Some(f) = api().and_then(|a| a.mci) else {
            return Err(u32::MAX);
        };
        let mut wide: Vec<u16> = cmd.encode_utf16().collect();
        wide.push(0);
        let mut ret = [0u16; 128];
        let code = unsafe { f(wide.as_ptr(), ret.as_mut_ptr(), ret.len() as u32, core::ptr::null_mut()) };
        if code != 0 {
            return Err(code);
        }
        let end = ret.iter().position(|&c| c == 0).unwrap_or(ret.len());
        Ok(String::from_utf16_lossy(&ret[..end]))
    }

    fn w_close() {
        let _ = mci(&format!("stop {ALIAS} wait"));
        let _ = mci(&format!("close {ALIAS} wait"));
        // Only this thread's devices: nothing stale can keep playing.
        let _ = mci("close all wait");
    }

    fn w_volume(pct: u8) -> core::result::Result<(), u32> {
        mci(&format!("setaudio {ALIAS} volume to {}", pct.min(100) as u32 * 10)).map(|_| ())
    }

    fn w_play(path: &str, pct: u8, from_ms: u64) -> core::result::Result<(), u32> {
        w_close();
        // `mpegvideo` plays MP3 and WAV and supports `setaudio volume`; the plain open is a
        // fallback for unusual WAV encodings.
        if let Err(e) = mci(&format!("open \"{path}\" type mpegvideo alias {ALIAS} wait")) {
            if mci(&format!("open \"{path}\" alias {ALIAS} wait")).is_err() {
                w_close();
                return Err(e);
            }
        }
        let _ = mci(&format!("set {ALIAS} time format milliseconds"));
        let _ = w_volume(pct);
        let started = from_ms > 0 && mci(&format!("play {ALIAS} from {from_ms}")).is_ok();
        if !started {
            if let Err(e) = mci(&format!("play {ALIAS}")) {
                w_close();
                return Err(e);
            }
        }
        Ok(())
    }

    fn w_mode() -> String {
        mci(&format!("status {ALIAS} mode")).map(|m| m.trim().to_ascii_lowercase()).unwrap_or_default()
    }

    fn w_position() -> Option<u64> {
        mci(&format!("status {ALIAS} position")).ok()?.trim().parse().ok()
    }

    enum Cmd {
        Play { path: String, volume: u8, from_ms: u64 },
        Close,
        Pause,
        Resume,
        Volume(u8),
        Mode,
        Position,
        Shutdown,
    }

    enum Resp {
        Done(core::result::Result<(), u32>),
        Text(String),
        Number(Option<u64>),
    }

    #[derive(Clone, Copy)]
    struct Worker {
        thread: Handle,
        request: Handle,
        done: Handle,
    }

    static CALLER: AtomicBool = AtomicBool::new(false);
    // 0 = stopped, 1 = running, 2 = stuck (timed out; no more commands)
    static WORKER_STATE: AtomicU8 = AtomicU8::new(0);
    static WORKER: Cell<Option<Worker>> = Cell(UnsafeCell::new(None));
    static REQUEST: Cell<Option<Cmd>> = Cell(UnsafeCell::new(None));
    static RESPONSE: Cell<Option<Resp>> = Cell(UnsafeCell::new(None));

    struct CallerGuard;
    impl CallerGuard {
        fn lock() -> Self {
            while CALLER.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
                core::hint::spin_loop();
            }
            Self
        }
    }
    impl Drop for CallerGuard {
        fn drop(&mut self) {
            CALLER.store(false, Ordering::Release);
        }
    }

    unsafe extern "system" fn worker_proc(_: *mut c_void) -> u32 {
        let (Some(a), Some(w)) = (api(), *WORKER.0.get()) else {
            return 1;
        };
        loop {
            if (a.wait)(w.request, INFINITE) != WAIT_OBJECT_0 {
                return 1;
            }
            fence(Ordering::Acquire);
            let Some(cmd) = (*REQUEST.0.get()).take() else {
                continue;
            };
            let stop = matches!(cmd, Cmd::Shutdown);
            let resp = match cmd {
                Cmd::Play { path, volume, from_ms } => Resp::Done(w_play(&path, volume, from_ms)),
                Cmd::Close | Cmd::Shutdown => {
                    w_close();
                    Resp::Done(Ok(()))
                }
                Cmd::Pause => Resp::Done(mci(&format!("pause {ALIAS}")).map(|_| ())),
                Cmd::Resume => Resp::Done(mci(&format!("resume {ALIAS}")).map(|_| ())),
                Cmd::Volume(v) => Resp::Done(w_volume(v)),
                Cmd::Mode => Resp::Text(w_mode()),
                Cmd::Position => Resp::Number(w_position()),
            };
            *RESPONSE.0.get() = Some(resp);
            fence(Ordering::Release);
            (a.set_event)(w.done);
            if stop {
                return 0;
            }
        }
    }

    /// Starts the worker if needed. Called with the caller lock held.
    fn ensure_worker(a: &Api) -> Option<Worker> {
        match WORKER_STATE.load(Ordering::Acquire) {
            1 => return unsafe { *WORKER.0.get() },
            2 => return None,
            _ => {}
        }
        unsafe {
            let request = (a.create_event)(core::ptr::null_mut(), 0, 0, core::ptr::null());
            let done = (a.create_event)(core::ptr::null_mut(), 0, 0, core::ptr::null());
            if request.is_null() || done.is_null() {
                for h in [request, done] {
                    if !h.is_null() {
                        (a.close_handle)(h);
                    }
                }
                return None;
            }
            *WORKER.0.get() = Some(Worker { thread: core::ptr::null_mut(), request, done });
            fence(Ordering::Release);
            let thread = (a.create_thread)(core::ptr::null_mut(), 0, worker_proc, core::ptr::null_mut(), 0, core::ptr::null_mut());
            if thread.is_null() {
                *WORKER.0.get() = None;
                (a.close_handle)(done);
                (a.close_handle)(request);
                return None;
            }
            let w = Worker { thread, request, done };
            *WORKER.0.get() = Some(w);
            WORKER_STATE.store(1, Ordering::Release);
            Some(w)
        }
    }

    fn send(cmd: Cmd, start: bool) -> Option<Resp> {
        let _guard = CallerGuard::lock();
        if !start && WORKER_STATE.load(Ordering::Acquire) != 1 {
            return None;
        }
        let a = api()?;
        let w = ensure_worker(&a)?;
        unsafe {
            *REQUEST.0.get() = Some(cmd);
            *RESPONSE.0.get() = None;
        }
        fence(Ordering::Release);
        if unsafe { (a.set_event)(w.request) } == 0 {
            return None;
        }
        let waited = unsafe { (a.wait)(w.done, WORKER_TIMEOUT_MS) };
        fence(Ordering::Acquire);
        if waited != WAIT_OBJECT_0 {
            WORKER_STATE.store(2, Ordering::Release);
            return None;
        }
        unsafe { (*RESPONSE.0.get()).take() }
    }

    fn done(r: Option<Resp>) -> core::result::Result<(), u32> {
        match r {
            Some(Resp::Done(r)) => r,
            _ => Err(u32::MAX),
        }
    }

    pub fn play(path: &str, volume: u8, from_ms: u64) -> core::result::Result<(), u32> {
        done(send(Cmd::Play { path: path.to_string(), volume, from_ms }, true))
    }
    pub fn close() {
        let _ = send(Cmd::Close, false);
    }
    pub fn pause() -> core::result::Result<(), u32> {
        done(send(Cmd::Pause, false))
    }
    pub fn resume() -> core::result::Result<(), u32> {
        done(send(Cmd::Resume, false))
    }
    pub fn set_volume(volume: u8) -> core::result::Result<(), u32> {
        done(send(Cmd::Volume(volume), false))
    }
    pub fn is_playing() -> bool {
        matches!(send(Cmd::Mode, false), Some(Resp::Text(m)) if m == "playing")
    }
    pub fn position_ms() -> Option<u64> {
        match send(Cmd::Position, false) {
            Some(Resp::Number(n)) => n,
            _ => None,
        }
    }

    /// Stops playback and ends the worker thread (on unload).
    pub fn shutdown() {
        let _guard = CallerGuard::lock();
        if WORKER_STATE.load(Ordering::Acquire) != 1 {
            return;
        }
        let (Some(a), Some(w)) = (api(), unsafe { *WORKER.0.get() }) else {
            WORKER_STATE.store(0, Ordering::Release);
            return;
        };
        unsafe {
            *REQUEST.0.get() = Some(Cmd::Shutdown);
            *RESPONSE.0.get() = None;
            fence(Ordering::Release);
            (a.set_event)(w.request);
            (a.wait)(w.done, 3_000);
            (a.wait)(w.thread, 3_000);
            *WORKER.0.get() = None;
            (a.close_handle)(w.thread);
            (a.close_handle)(w.done);
            (a.close_handle)(w.request);
        }
        WORKER_STATE.store(0, Ordering::Release);
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod imp {
    pub fn is_available() -> bool {
        false
    }
    pub fn play(_path: &str, _volume: u8, _from_ms: u64) -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn close() {}
    pub fn pause() -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn resume() -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn set_volume(_volume: u8) -> core::result::Result<(), u32> {
        Err(1)
    }
    pub fn is_playing() -> bool {
        false
    }
    pub fn position_ms() -> Option<u64> {
        None
    }
    pub fn shutdown() {}
}

pub use imp::{close, is_available, is_playing, pause, play, position_ms, resume, set_volume, shutdown};

/// What the chase soundtrack needs from a player; tests swap in a recording mock.
pub trait AudioOps {
    fn is_available(&self) -> bool;
    fn play(&mut self, path: &str, volume_pct: u8) -> core::result::Result<(), u32>;
    fn stop_and_close(&mut self);
    fn set_volume(&mut self, volume_pct: u8) -> core::result::Result<(), u32>;
    fn is_playing(&mut self) -> bool;
}

/// The real player.
pub struct SystemAudio;

impl AudioOps for SystemAudio {
    fn is_available(&self) -> bool {
        is_available()
    }
    fn play(&mut self, path: &str, volume_pct: u8) -> core::result::Result<(), u32> {
        play(path, volume_pct, 0)
    }
    fn stop_and_close(&mut self) {
        close();
    }
    fn set_volume(&mut self, volume_pct: u8) -> core::result::Result<(), u32> {
        set_volume(volume_pct)
    }
    fn is_playing(&mut self) -> bool {
        is_playing()
    }
}
