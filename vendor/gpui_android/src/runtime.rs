//! Process-level Android runtime: entry point support, event loop, and the
//! thread-safe bridge between JNI callbacks and GPUI's main thread.
//!
//! `android_main` owns the Rust main thread. That thread is attached to the JVM
//! by `android-activity`, but JNI callbacks from Java arrive on the JVM UI
//! thread. They never touch GPUI state directly: they push onto [`QUEUE`] and
//! wake the looper, which drains the queue on the main thread.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    ffi::{c_long, c_void},
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use android_activity::{
    input::{Keycode, MetaState},
    AndroidApp, AndroidAppWaker, MainEvent, PollEvent,
};
use anyhow::{anyhow, Result};
use futures::channel::oneshot;
use gpui::{AppLifecyclePhase, KeyDownEvent, KeyUpEvent, PlatformInput};
use log::{debug, info, warn};
use ndk::native_window::NativeWindow;

use crate::{
    jni_bridge::JniBridge,
    platform::{AndroidPlatform, AndroidPlatformInner},
};

/// Re-exported because the platform imports it from the runtime module.
pub(crate) use crate::jni_bridge::InsetsPx;

/// How long `init` waits for the first `ANativeWindow` before letting the app
/// start anyway (the window is then created on the first `InitWindow`).
const INITIAL_WINDOW_TIMEOUT: Duration = Duration::from_secs(2);

static APP: OnceLock<AndroidApp> = OnceLock::new();
static WAKER: OnceLock<AndroidAppWaker> = OnceLock::new();
static JNI: OnceLock<Option<JniBridge>> = OnceLock::new();

static PENDING_WINDOW: Mutex<Option<NativeWindow>> = Mutex::new(None);
static INITIAL_LIFECYCLE: AtomicU8 = AtomicU8::new(PHASE_FOREGROUND);

/// Latest insets derived from `AndroidApp::content_rect`.
static INSETS: Mutex<Option<InsetsPx>> = Mutex::new(None);

/// Set by `schedule_frame` / Java frame callbacks; the loop consumes it.
static FRAME_PENDING: AtomicBool = AtomicBool::new(false);

/// Mirrors `PlatformWindow::set_back_enabled` for the Java back handler.
static BACK_ENABLED: AtomicBool = AtomicBool::new(false);

static QUEUE: Mutex<VecDeque<QueuedEvent>> = Mutex::new(VecDeque::new());
static PATH_PICKERS: Mutex<Option<HashMap<i32, oneshot::Sender<Result<Option<Vec<PathBuf>>>>>>> =
    Mutex::new(None);
static NEXT_PICKER_ID: AtomicI32 = AtomicI32::new(1);

/// `ClipboardManager` text pushed by `GpuiBridge.clipboardChanged`, used when a
/// direct read is unavailable.
static CLIPBOARD_CACHE: Mutex<Option<String>> = Mutex::new(None);

thread_local! {
    /// The NDK choreographer clock. Main-thread only; `init` installs it.
    static FRAME_CLOCK: RefCell<Option<Rc<FrameClock>>> = const { RefCell::new(None) };
}

const PHASE_ACTIVE: u8 = 0;
const PHASE_INACTIVE: u8 = 1;
const PHASE_BACKGROUND: u8 = 2;
const PHASE_FOREGROUND: u8 = 3;

/// A text-input operation from the Java `InputConnection`.
#[derive(Clone, Debug)]
pub(crate) enum ImeEvent {
    Commit(String),
    SetComposing { text: String, start: i32, end: i32 },
    FinishComposing,
    DeleteSurrounding { before: i32, after: i32 },
    EditorAction(i32),
}

enum QueuedEvent {
    FrameTick,
    Insets(InsetsPx),
    Ime(ImeEvent),
    Back,
    JavaKey {
        action: i32,
        key_code: i32,
        meta_state: i32,
        unicode: i32,
    },
}

/// Installs logging, remembers the app handle, captures the first native window
/// and points the app's data directories at Android storage.
pub fn init(app: AndroidApp) {
    init_logging();

    let waker = app.create_waker();
    let _ = WAKER.set(waker.clone());
    let _ = APP.set(app.clone());
    FRAME_CLOCK.with(|clock| {
        *clock.borrow_mut() = Some(Rc::new(FrameClock::new(waker)));
    });

    // SAFETY: both pointers come from the live `android-activity` runtime and
    // are valid for the rest of the process.
    let bridge = unsafe { JniBridge::new(app.vm_as_ptr().cast(), app.activity_as_ptr().cast()) }
        .map_err(|error| {
            warn!("gpui_android: JNI bridge unavailable: {error:#}");
            error
        })
        .ok();
    let _ = JNI.set(bridge);

    init_storage_paths();
    capture_initial_state(&app);
    info!(
        "gpui_android: runtime ready (sdk {}, window {})",
        AndroidApp::sdk_version(),
        PENDING_WINDOW
            .lock()
            .map(|window| window.is_some())
            .unwrap_or(false)
    );
}

/// Android has no `$HOME`; the app's files dir is the closest equivalent.
///
/// `RSCODE_HOME` and `RSCODE_USER_DATA` are what the patched RSCode reads before
/// `main` touches settings, so they are set here rather than in the app layer.
/// `RSCODE_APP_ROOT` points at the extracted assets.
fn init_storage_paths() {
    let files_dir = bridge().and_then(|bridge| bridge.files_dir());
    let Some(files_dir) = files_dir.filter(|dir| !dir.is_empty()) else {
        warn!("gpui_android: could not resolve the app files dir");
        return;
    };
    set_env("RSCODE_HOME", &files_dir);
    set_env("RSCODE_USER_DATA", &format!("{files_dir}/user-data"));
    // The workbench's Android `os_locale()` reads this instead of falling back
    // to en-US; the Java host returns the device locale as a BCP 47 tag.
    if let Some(locale) = bridge()
        .and_then(|bridge| bridge.system_locale())
        .filter(|locale| !locale.is_empty())
    {
        set_env("RSCODE_LOCALE", &locale);
    }
    let app_root = bridge()
        .and_then(|bridge| bridge.prepare_app_root())
        .filter(|root| !root.is_empty())
        .unwrap_or_else(|| format!("{files_dir}/app-root"));
    set_env("RSCODE_APP_ROOT", &app_root);

    // The extension host needs a short, writable temporary directory (its
    // socket path is length-limited) and the location of the Node runtime the
    // APK unpacks into the native library directory.
    if let Some(cache_dir) = bridge()
        .and_then(|bridge| bridge.cache_dir())
        .filter(|dir| !dir.is_empty())
    {
        set_env("RSCODE_CACHE_DIR", &cache_dir);
        set_env("TMPDIR", &cache_dir);
    }
    if let Some(native_library_dir) = bridge()
        .and_then(|bridge| bridge.native_library_dir())
        .filter(|dir| !dir.is_empty())
    {
        set_env(
            "RSCODE_NODE_BIN",
            &format!("{native_library_dir}/libnode_bin.so"),
        );
    }

    // The embedded git binary lives in nativeLibraryDir with an executable
    // permission. Put a `git` symlink directory on PATH for the extension
    // host, and point Git's helper/template/CA paths at the extracted tree.
    if let Some(git_bin) = bridge().and_then(|bridge| bridge.git_bin()) {
        set_env("RSCODE_GIT_BIN", &git_bin);
    }
    if let Some(git_bin_dir) = bridge().and_then(|bridge| bridge.git_bin_dir()) {
        let path = std::env::var("PATH").unwrap_or_default();
        set_env("PATH", &format!("{git_bin_dir}:{path}"));
    }
    set_env("GIT_EXEC_PATH", &format!("{app_root}/git/libexec/git-core"));
    set_env("GIT_TEMPLATE_DIR", &format!("{app_root}/git/share/git-core/templates"));
    set_env("GIT_SSL_CAINFO", &format!("{app_root}/git/share/git-minimal/curl-ca-bundle.crt"));
}

fn set_env(key: &str, value: &str) {
    // SAFETY: called before any GPUI threads are spawned.
    unsafe { std::env::set_var(key, value) };
}

fn bridge() -> Option<&'static JniBridge> {
    JNI.get().and_then(|bridge| bridge.as_ref())
}

pub(crate) fn new_platform() -> Result<std::rc::Rc<AndroidPlatform>> {
    let app = APP
        .get()
        .ok_or_else(|| anyhow!("gpui_android::init was not called"))?
        .clone();
    AndroidPlatform::new(app)
}

/// Called after the app's `main` returns. GPUI's event loop normally does not
/// return before the process is killed, so this is mostly a shutdown hook.
pub fn shutdown() {
    info!("gpui_android: main returned");
}

fn init_logging() {
    let _ = android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("gpui_android"),
    );
}

fn capture_initial_state(app: &AndroidApp) {
    let mut window = app.native_window();
    let mut phase = if window.is_some() {
        AppLifecyclePhase::Active
    } else {
        AppLifecyclePhase::Foreground
    };
    let deadline = Instant::now() + INITIAL_WINDOW_TIMEOUT;

    while window.is_none() && Instant::now() < deadline {
        app.poll_events(Some(Duration::from_millis(16)), |event| {
            if let PollEvent::Main(event) = event {
                phase = phase_for_main_event(&event).unwrap_or(phase);
                if matches!(event, MainEvent::InitWindow { .. }) {
                    window = app.native_window();
                }
            }
        });
        if window.is_none() {
            window = app.native_window();
        }
    }

    if window.is_none() {
        warn!(
            "gpui_android: no ANativeWindow after {INITIAL_WINDOW_TIMEOUT:?}; \
             deferring surface creation"
        );
    }
    INITIAL_LIFECYCLE.store(encode_phase(phase), Ordering::Release);
    if let Ok(mut slot) = PENDING_WINDOW.lock() {
        *slot = window;
    }
}

pub(crate) fn pending_window() -> Option<NativeWindow> {
    PENDING_WINDOW.lock().ok().and_then(|mut slot| slot.take())
}

pub(crate) fn initial_lifecycle() -> AppLifecyclePhase {
    decode_phase(INITIAL_LIFECYCLE.load(Ordering::Acquire))
}

fn encode_phase(phase: AppLifecyclePhase) -> u8 {
    match phase {
        AppLifecyclePhase::Active => PHASE_ACTIVE,
        AppLifecyclePhase::Inactive => PHASE_INACTIVE,
        AppLifecyclePhase::Background => PHASE_BACKGROUND,
        AppLifecyclePhase::Foreground => PHASE_FOREGROUND,
        AppLifecyclePhase::Disconnected => PHASE_FOREGROUND,
    }
}

fn decode_phase(phase: u8) -> AppLifecyclePhase {
    match phase {
        PHASE_ACTIVE => AppLifecyclePhase::Active,
        PHASE_INACTIVE => AppLifecyclePhase::Inactive,
        PHASE_BACKGROUND => AppLifecyclePhase::Background,
        _ => AppLifecyclePhase::Foreground,
    }
}

pub(crate) fn phase_for_main_event(event: &MainEvent<'_>) -> Option<AppLifecyclePhase> {
    Some(match event {
        MainEvent::Start => AppLifecyclePhase::Foreground,
        MainEvent::Resume { .. } => AppLifecyclePhase::Active,
        MainEvent::Pause => AppLifecyclePhase::Inactive,
        MainEvent::Stop => AppLifecyclePhase::Background,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Frame requests
// ---------------------------------------------------------------------------

pub(crate) fn request_frame_now() {
    FRAME_PENDING.store(true, Ordering::Release);
    wake();
}

pub(crate) fn take_frame_pending() -> bool {
    let vsync = FRAME_CLOCK
        .with(|clock| clock.borrow().clone())
        .is_some_and(|clock| clock.take_tick());
    let forced = FRAME_PENDING.swap(false, Ordering::AcqRel);
    vsync | forced
}

pub(crate) fn has_frame_pending() -> bool {
    FRAME_PENDING.load(Ordering::Acquire)
        || FRAME_CLOCK.with(|clock| {
            clock
                .borrow()
                .as_ref()
                .is_some_and(|clock| clock.is_pending())
        })
}

fn wake() {
    if let Some(waker) = WAKER.get() {
        waker.wake();
    }
}

pub(crate) fn wake_main_loop() {
    wake();
}

/// Schedules the next frame at vsync.
///
/// Coalesces through the NDK `AChoreographer` (one callback at a time); the
/// callback marks a frame due and wakes the looper. Without a choreographer it
/// falls back to an immediate wake, paced by the main loop.
pub(crate) fn schedule_frame() {
    let clock = FRAME_CLOCK.with(|clock| clock.borrow().clone());
    let posted = clock.is_some_and(|clock| clock.request());
    if !posted {
        request_frame_now();
    }
}

/// One vsync callback at a time, through the NDK choreographer.
///
/// `AChoreographer_postFrameCallback` delivers on the looper of the thread that
/// called it, so the clock is main-thread only.
struct FrameClock {
    instance: *mut AChoreographer,
    pending: Cell<bool>,
    signal: RefCell<Option<Arc<FrameSignal>>>,
    waker: AndroidAppWaker,
}

struct FrameSignal {
    fired: AtomicBool,
    waker: AndroidAppWaker,
}

#[repr(C)]
struct AChoreographer {
    _private: [u8; 0],
}

type FrameCallback = extern "C" fn(frame_time_nanos: c_long, data: *mut c_void);

unsafe extern "C" {
    fn AChoreographer_getInstance() -> *mut AChoreographer;
    fn AChoreographer_postFrameCallback(
        choreographer: *mut AChoreographer,
        callback: FrameCallback,
        data: *mut c_void,
    );
}

impl FrameClock {
    fn new(waker: AndroidAppWaker) -> Self {
        // SAFETY: called on the main thread, which has a Looper attached.
        let instance = unsafe { AChoreographer_getInstance() };
        if instance.is_null() {
            warn!("gpui_android: AChoreographer unavailable; frames follow the looper");
        }
        Self {
            instance,
            pending: Cell::new(false),
            signal: RefCell::new(None),
            waker,
        }
    }

    /// Posts one vsync callback. Returns false when no choreographer exists.
    fn request(&self) -> bool {
        if self.pending.get() {
            return true;
        }
        if self.instance.is_null() {
            return false;
        }
        self.pending.set(true);
        let signal = Arc::new(FrameSignal {
            fired: AtomicBool::new(false),
            waker: self.waker.clone(),
        });
        self.signal.replace(Some(signal.clone()));
        let data = Arc::into_raw(signal) as *mut c_void;
        // SAFETY: `instance` is the looper-bound choreographer and `data` is a
        // valid `Arc<FrameSignal>` consumed by the callback (or leaked once).
        unsafe { AChoreographer_postFrameCallback(self.instance, frame_callback, data) };
        true
    }

    fn take_tick(&self) -> bool {
        let signal = self.signal.borrow().clone();
        let Some(signal) = signal else {
            return false;
        };
        if !signal.fired.swap(false, Ordering::AcqRel) {
            return false;
        }
        self.signal.replace(None);
        self.pending.set(false);
        true
    }

    fn is_pending(&self) -> bool {
        self.pending.get()
    }
}

extern "C" fn frame_callback(_frame_time_nanos: c_long, data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` came from `Arc::into_raw` and owns one strong reference,
    // consumed here.
    let signal = unsafe { Arc::from_raw(data as *const FrameSignal) };
    signal.fired.store(true, Ordering::Release);
    signal.waker.wake();
}

// ---------------------------------------------------------------------------
// Back handling mirror
// ---------------------------------------------------------------------------

pub(crate) fn set_back_enabled(enabled: bool) {
    BACK_ENABLED.store(enabled, Ordering::Release);
}

pub(crate) fn back_enabled() -> bool {
    BACK_ENABLED.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// Platform services through JNI (with safe fallbacks)
// ---------------------------------------------------------------------------

pub(crate) fn clipboard_text() -> Option<String> {
    bridge()
        .and_then(|bridge| bridge.clipboard_text())
        .or_else(|| CLIPBOARD_CACHE.lock().ok().and_then(|text| text.clone()))
}

pub(crate) fn cache_clipboard(text: String) {
    if let Ok(mut slot) = CLIPBOARD_CACHE.lock() {
        *slot = Some(text);
    }
}

pub(crate) fn set_clipboard_text(text: &str) {
    if let Some(bridge) = bridge() {
        bridge.set_clipboard(text);
    }
    cache_clipboard(text.to_owned());
}

pub(crate) fn open_url(url: &str) {
    if let Some(bridge) = bridge() {
        bridge.open_url(url);
    } else {
        debug!("gpui_android: cannot open {url}, Java bridge missing");
    }
}

/// Window insets, derived from the visible content rectangle.
///
/// `AndroidApp::content_rect` shrinks when the IME is shown and excludes the
/// system bars, which is exactly what GPUI's `WindowInsets` wants. The Java host
/// does not need to be involved.
pub(crate) fn latest_insets() -> Option<InsetsPx> {
    if let Ok(cached) = INSETS.lock() {
        if let Some(insets) = *cached {
            return Some(insets);
        }
    }
    let app = APP.get()?;
    let native = app.native_window()?;
    let rect = app.content_rect();
    let width = native.width();
    let height = native.height();
    let insets = InsetsPx {
        left: rect.left.max(0),
        top: rect.top.max(0),
        right: (width - rect.right).max(0),
        bottom: (height - rect.bottom).max(0),
        // `content_rect` already accounts for the IME; its lower bound is the
        // top of the keyboard for GPUI's purposes.
        ime_bottom: (height - rect.bottom).max(0),
    };
    if let Ok(mut slot) = INSETS.lock() {
        *slot = Some(insets);
    }
    Some(insets)
}

pub(crate) fn set_keep_screen_on(on: bool) {
    if let Some(bridge) = bridge() {
        bridge.set_keep_screen_on(on);
    }
}

pub(crate) fn set_soft_input_visible(visible: bool) {
    if let Some(bridge) = bridge() {
        if visible {
            bridge.show_ime(1);
        } else {
            bridge.hide_ime();
        }
    }
}

pub(crate) fn finish_activity() {
    if let Some(bridge) = bridge() {
        bridge.finish_activity();
    }
}

pub(crate) fn native_library_dir() -> Option<String> {
    bridge().and_then(|bridge| bridge.native_library_dir())
}

// ---------------------------------------------------------------------------
// File pickers
// ---------------------------------------------------------------------------

pub(crate) fn pick_paths(
    files: bool,
    directories: bool,
    multiple: bool,
    _prompt: Option<String>,
) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    let (sender, receiver) = oneshot::channel();
    let id = next_picker_id();
    register_picker(id, sender);

    // The Java picker is either documents or a directory tree, never both.
    let directory = directories && !files;
    let result = match bridge() {
        Some(bridge) => bridge.request_file(id, directory, multiple),
        None => Err(anyhow!("the Java bridge is unavailable")),
    };

    if let Err(error) = result {
        fail_picker(id, error);
    }
    receiver
}

pub(crate) fn prompt_for_new_path(
    suggested_name: Option<String>,
) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    let (sender, receiver) = oneshot::channel();
    let id = next_picker_id();
    register_picker(id, sender);

    let name = suggested_name.unwrap_or_else(|| "untitled".to_owned());
    let result = match bridge() {
        Some(bridge) => bridge.request_save(id, &name),
        None => Err(anyhow!("the Java bridge is unavailable")),
    };

    if let Err(error) = result {
        fail_picker(id, error);
    }
    receiver
}

fn next_picker_id() -> i32 {
    let id = NEXT_PICKER_ID.fetch_add(1, Ordering::Relaxed);
    if id <= 0 {
        NEXT_PICKER_ID.store(2, Ordering::Relaxed);
        1
    } else {
        id
    }
}

fn register_picker(id: i32, sender: oneshot::Sender<Result<Option<Vec<PathBuf>>>>) {
    let mut pickers = PATH_PICKERS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    pickers.get_or_insert_with(HashMap::new).insert(id, sender);
}

fn fail_picker(id: i32, error: anyhow::Error) {
    if let Some(sender) = take_picker(id) {
        let _ = sender.send(Err(error.context("failed to open the Android file picker")));
    }
}

fn take_picker(id: i32) -> Option<oneshot::Sender<Result<Option<Vec<PathBuf>>>>> {
    let mut pickers = PATH_PICKERS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    pickers.as_mut().and_then(|pickers| pickers.remove(&id))
}

/// Resolves a pending SAF request from `GpuiBridge.fileResult`.
pub(crate) fn resolve_path_picker(id: i32, paths: Vec<String>) {
    let Some(sender) = take_picker(id) else {
        return;
    };
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let value = if paths.is_empty() {
        Ok(None)
    } else {
        Ok(Some(paths))
    };
    if sender.send(value).is_err() {
        debug!("gpui_android: path picker receiver was dropped");
    }
}

// ---------------------------------------------------------------------------
// Event queue (written by the JVM UI thread)
// ---------------------------------------------------------------------------

pub(crate) fn post_frame_tick() {
    push_event(QueuedEvent::FrameTick);
}

pub(crate) fn post_insets(insets: InsetsPx) {
    push_event(QueuedEvent::Insets(insets));
}

pub(crate) fn post_ime(event: ImeEvent) {
    push_event(QueuedEvent::Ime(event));
}

pub(crate) fn post_back() {
    push_event(QueuedEvent::Back);
}

pub(crate) fn post_java_key(action: i32, key_code: i32, meta_state: i32, unicode: i32) {
    push_event(QueuedEvent::JavaKey {
        action,
        key_code,
        meta_state,
        unicode,
    });
}

/// Motion events forwarded through Java.
///
/// The NativeActivity input queue is the authoritative source (`runtime` drains
/// it on `InputAvailable`), so routing the same events through Java would
/// duplicate every touch. The export exists because `GpuiBridge` declares it;
/// crossing points are logged to make a misconfigured host obvious.
pub(crate) fn post_java_motion(
    action: i32,
    pointer_id: i32,
    x: f32,
    y: f32,
    pressure: f32,
    source: i32,
    down_time: i64,
) {
    debug!(
        "gpui_android: ignoring Java motionEvent (action={action}, id={pointer_id}, \
         x={x}, y={y}, pressure={pressure}, source={source}, down={down_time}); \
         the NDK input queue is authoritative"
    );
}

fn push_event(event: QueuedEvent) {
    let mut queue = QUEUE.lock().unwrap_or_else(|poison| poison.into_inner());
    if queue.len() > 256 {
        queue.pop_front();
    }
    queue.push_back(event);
    drop(queue);
    wake();
}

pub(crate) fn drain_queued_events(platform: &AndroidPlatformInner) -> bool {
    let events = {
        let mut queue = QUEUE.lock().unwrap_or_else(|poison| poison.into_inner());
        std::mem::take(&mut *queue)
    };
    if events.is_empty() {
        return false;
    }
    for event in events {
        match event {
            QueuedEvent::FrameTick => {
                FRAME_PENDING.store(true, Ordering::Release);
            }
            QueuedEvent::Insets(insets) => {
                if let Ok(mut slot) = INSETS.lock() {
                    *slot = Some(insets);
                }
                platform.update_insets(insets);
            }
            QueuedEvent::Ime(event) => platform.apply_ime_event(event),
            QueuedEvent::Back => platform.dispatch_back(),
            QueuedEvent::JavaKey {
                action,
                key_code,
                meta_state,
                unicode,
            } => forward_java_key(platform, action, key_code, meta_state, unicode),
        }
    }
    true
}

/// Turns a Java `keyEvent` into GPUI key input. The NDK input queue is the
/// normal path; this exists for hosts that route keys through the bridge.
fn forward_java_key(
    platform: &AndroidPlatformInner,
    action: i32,
    key_code: i32,
    meta_state: i32,
    unicode: i32,
) {
    let Some(window) = platform.window() else {
        return;
    };
    let typed = char::from_u32(unicode as u32).filter(|character| !character.is_control());
    let Some(keystroke) = crate::keyboard::keystroke_for(
        Keycode::from(key_code as u32),
        MetaState(meta_state as u32),
        typed,
    ) else {
        return;
    };
    let input = if action == 0 {
        // AKEY_EVENT_ACTION_DOWN
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        })
    } else {
        PlatformInput::KeyUp(KeyUpEvent { keystroke })
    };
    window.dispatch_input(input);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_round_trips() {
        for phase in [
            AppLifecyclePhase::Active,
            AppLifecyclePhase::Inactive,
            AppLifecyclePhase::Background,
            AppLifecyclePhase::Foreground,
        ] {
            assert_eq!(decode_phase(encode_phase(phase)), phase);
        }
    }
}
