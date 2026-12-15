//! [`gpui::Platform`] for Android.
//!
//! The platform owns the GPUI executors, the text system, the clipboard
//! fallback, the single display, and the one window an Android activity shows.
//! It also runs the main event loop driven by `AndroidApp::poll_events`.
//!
//! Lifecycle mapping (GPUI documents the Android column itself):
//!
//! | Android      | GPUI `AppLifecyclePhase` |
//! |--------------|--------------------------|
//! | `onStart`    | `Foreground`             |
//! | `onResume`   | `Active`                 |
//! | `onPause`    | `Inactive`               |
//! | `onStop`     | `Background`             |
//!
//! The surface is *not* released on `Stop`; `TerminateWindow` is the signal
//! that the `ANativeWindow` is going away, and that is where the wgpu surface is
//! unconfigured (the device and atlas survive for a fast resume).

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use android_activity::{AndroidApp, MainEvent, PollEvent};
use anyhow::{anyhow, Result};
use futures::channel::oneshot;
use gpui::{
    px, size, Action, ActivityGuard, AnyWindowHandle, AppLifecyclePhase, BackgroundExecutor,
    ClipboardItem, Corners, CursorStyle, DevicePixels, Edges, ForegroundExecutor, Keymap, Menu,
    MenuItem, OperatingSystem, PathPromptOptions, Platform, PlatformDisplay, PlatformInfo,
    PlatformKeyboardLayout, PlatformKeyboardMapper, PlatformTarget, PlatformTextSystem, PowerMode,
    Size, SystemNotification, SystemNotificationResponse, Task, ThermalState, WindowAppearance,
    WindowInsets, WindowParams, WindowVisibility,
};
use log::{debug, info, warn};

use crate::{
    dispatcher::{AndroidDispatcher, MainQueue},
    display::{AndroidDisplay, DisplayMetrics},
    input::{self, WindowInput},
    keyboard::{self, AndroidKeyboardLayout},
    runtime::{self, ImeEvent, InsetsPx},
    text_system,
    window::{AndroidWindow, AndroidWindowShared},
};

/// Invokes a registered platform callback without holding the `RefCell` borrow
/// while user code runs, then restores it.
macro_rules! notify_platform_callback {
    ($inner:expr, $field:ident $(, $arg:expr)* $(,)?) => {{
        let mut callback = $inner.callbacks.borrow_mut().$field.take();
        if let Some(callback) = callback.as_mut() {
            callback($($arg),*);
        }
        $inner.callbacks.borrow_mut().$field = callback;
    }};
}

/// Callbacks registered by GPUI. Each is replaced when GPUI re-registers; the
/// take/call/restore pattern keeps the `RefCell` unborrowed while user code runs.
#[derive(Default)]
pub(crate) struct PlatformCallbacks {
    pub(crate) quit: Option<Box<dyn FnMut() -> bool>>,
    pub(crate) reopen: Option<Box<dyn FnMut()>>,
    pub(crate) system_sleep: Option<Box<dyn FnMut()>>,
    pub(crate) system_wake: Option<Box<dyn FnMut()>>,
    pub(crate) lifecycle: Option<Box<dyn FnMut(AppLifecyclePhase)>>,
    pub(crate) memory_warning: Option<Box<dyn FnMut()>>,
    pub(crate) thermal_changed: Option<Box<dyn FnMut()>>,
    pub(crate) power_mode_changed: Option<Box<dyn FnMut()>>,
    pub(crate) displays_changed: Option<Box<dyn FnMut()>>,
    pub(crate) open_urls: Option<Box<dyn FnMut(Vec<String>)>>,
    pub(crate) text_scale_changed: Option<Box<dyn FnMut()>>,
    pub(crate) keyboard_layout_changed: Option<Box<dyn FnMut()>>,
    pub(crate) app_menu_action: Option<Box<dyn FnMut(&dyn Action)>>,
    pub(crate) will_open_app_menu: Option<Box<dyn FnMut()>>,
    pub(crate) validate_app_menu_command: Option<Box<dyn FnMut(&dyn Action) -> bool>>,
    pub(crate) notification_response: Option<Box<dyn FnMut(SystemNotificationResponse)>>,
    /// URLs delivered before `on_open_urls` was registered.
    pub(crate) pending_open_urls: Vec<String>,
}

pub(crate) struct AndroidPlatformInner {
    pub(crate) app: AndroidApp,
    pub(crate) dispatcher: Arc<AndroidDispatcher>,
    pub(crate) main_queue: RefCell<MainQueue>,
    pub(crate) foreground_executor: ForegroundExecutor,
    pub(crate) background_executor: BackgroundExecutor,
    pub(crate) text_system: Arc<dyn PlatformTextSystem>,
    pub(crate) callbacks: RefCell<PlatformCallbacks>,
    pub(crate) window: RefCell<Option<Rc<AndroidWindowShared>>>,
    pub(crate) active_window: RefCell<Option<AnyWindowHandle>>,
    pub(crate) display: Rc<AndroidDisplay>,
    pub(crate) metrics: Cell<DisplayMetrics>,
    pub(crate) appearance: Cell<WindowAppearance>,
    pub(crate) lifecycle: Cell<AppLifecyclePhase>,
    pub(crate) resumed: Cell<bool>,
    pub(crate) quitting: Arc<AtomicBool>,
    pub(crate) clipboard_fallback: RefCell<Option<String>>,
    pub(crate) cursor_visible: Cell<bool>,
    pub(crate) thermal_state: Cell<ThermalState>,
    pub(crate) pending_native_window: RefCell<Option<ndk::native_window::NativeWindow>>,
    pub(crate) input_state: RefCell<input::InputState>,
}

pub struct AndroidPlatform {
    inner: Rc<AndroidPlatformInner>,
}

impl AndroidPlatform {
    pub(crate) fn new(app: AndroidApp) -> Result<Rc<Self>> {
        let quit = Arc::new(AtomicBool::new(false));
        let waker = app.create_waker();
        let (dispatcher, main_queue) = AndroidDispatcher::new(waker, Arc::clone(&quit));

        let density = app.config().density().unwrap_or(160);
        let scale_factor = (density as f32 / 160.0).max(0.5);
        let size_px = app
            .native_window()
            .map(|window| size(DevicePixels(window.width()), DevicePixels(window.height())))
            .unwrap_or_else(|| size(DevicePixels(0), DevicePixels(0)));
        let metrics = DisplayMetrics {
            size_px,
            scale_factor,
        };
        let display = Rc::new(AndroidDisplay::new(metrics));

        let appearance = appearance_for(&app);
        let lifecycle = runtime::initial_lifecycle();

        let text_system = text_system::new_text_system();
        let foreground_executor = ForegroundExecutor::new(dispatcher.clone());
        let background_executor = BackgroundExecutor::new(dispatcher.clone());

        let inner = Rc::new(AndroidPlatformInner {
            app,
            dispatcher,
            main_queue: RefCell::new(main_queue),
            foreground_executor,
            background_executor,
            text_system,
            callbacks: RefCell::new(PlatformCallbacks::default()),
            window: RefCell::new(None),
            active_window: RefCell::new(None),
            display,
            metrics: Cell::new(metrics),
            appearance: Cell::new(appearance),
            lifecycle: Cell::new(lifecycle),
            resumed: Cell::new(matches!(lifecycle, AppLifecyclePhase::Active)),
            quitting: quit,
            clipboard_fallback: RefCell::new(None),
            cursor_visible: Cell::new(true),
            thermal_state: Cell::new(ThermalState::Nominal),
            pending_native_window: RefCell::new(runtime::pending_window()),
            input_state: RefCell::new(input::InputState::default()),
        });

        Ok(Rc::new(Self { inner }))
    }
}

impl AndroidPlatformInner {
    pub(crate) fn scale_factor(&self) -> f32 {
        let scale = self.metrics.get().scale_factor;
        if scale > 0.0 {
            scale
        } else {
            1.0
        }
    }

    pub(crate) fn window(&self) -> Option<Rc<AndroidWindowShared>> {
        self.window.borrow().clone()
    }

    fn main_loop_timeout(&self) -> Option<Duration> {
        // Block until something wakes the looper (queued work, vsync, input,
        // activity events) unless a frame is already due.
        if runtime::has_frame_pending() {
            Some(Duration::ZERO)
        } else {
            None
        }
    }

    // -----------------------------------------------------------------------
    // Event loop
    // -----------------------------------------------------------------------

    pub(crate) fn run_event_loop(&self) {
        info!("gpui_android: entering main loop");
        while !self.quitting.load(Ordering::Acquire) {
            self.main_queue.borrow().drain();
            runtime::drain_queued_events(self);
            if self.quitting.load(Ordering::Acquire) {
                break;
            }

            if runtime::take_frame_pending() {
                self.render_frame();
            }

            let timeout = self.main_loop_timeout();
            self.app.poll_events(timeout, |event| match event {
                PollEvent::Main(event) => self.handle_main_event(event),
                PollEvent::Wake | PollEvent::Timeout => {}
                _ => {}
            });
        }
        self.shutdown();
    }

    fn render_frame(&self) {
        if !self.resumed.get() {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        window.request_platform_frame();
    }

    fn handle_main_event(&self, event: MainEvent<'_>) {
        match event {
            MainEvent::InitWindow { .. } => {
                if let Some(native) = self.app.native_window() {
                    self.attach_surface(native);
                }
                self.refresh_insets();
            }
            MainEvent::TerminateWindow { .. } => self.detach_surface(),
            MainEvent::WindowResized { .. } => self.surface_resized(),
            MainEvent::RedrawNeeded { .. } => runtime::request_frame_now(),
            MainEvent::ContentRectChanged { .. } => {
                self.refresh_insets();
                self.notify_resize();
            }
            MainEvent::GainedFocus => {
                if let Some(window) = self.window() {
                    window.set_active(true);
                    window.set_hovered(true);
                }
            }
            MainEvent::LostFocus => {
                if let Some(window) = self.window() {
                    window.set_active(false);
                    window.set_hovered(false);
                }
            }
            MainEvent::ConfigChanged { .. } => self.config_changed(),
            MainEvent::LowMemory => self.notify_memory_warning(),
            MainEvent::Start => self.notify_lifecycle(AppLifecyclePhase::Foreground),
            MainEvent::Resume { .. } => {
                self.resumed.set(true);
                self.notify_lifecycle(AppLifecyclePhase::Active);
                self.call_system_wake();
                runtime::request_frame_now();
            }
            MainEvent::Pause => {
                self.notify_lifecycle(AppLifecyclePhase::Inactive);
            }
            MainEvent::Stop => {
                self.resumed.set(false);
                self.notify_lifecycle(AppLifecyclePhase::Background);
                self.call_system_sleep();
            }
            MainEvent::SaveState { .. } => {
                // GPUI has no portable save-state hook; application state lives
                // in its own settings storage. Nothing to serialise here.
            }
            MainEvent::Destroy => {
                self.request_quit();
                self.quitting.store(true, Ordering::Release);
            }
            MainEvent::InsetsChanged { .. } => self.refresh_insets(),
            MainEvent::InputAvailable => self.drain_input(),
            _ => {}
        }
    }

    fn drain_input(&self) {
        let mut pending: Vec<WindowInput> = Vec::new();
        match self.app.input_events_iter() {
            Ok(mut events) => loop {
                let mut batch = Vec::new();
                let read = events.next(|event| {
                    let mut state = self.input_state.borrow_mut();
                    batch.extend(input::translate(event, self, &mut state));
                    android_activity::InputStatus::Handled
                });
                pending.append(&mut batch);
                if !read {
                    break;
                }
            },
            Err(error) => debug!("gpui_android: input iterator unavailable: {error:?}"),
        }

        for event in pending {
            match event {
                WindowInput::Input(input) => {
                    if let Some(window) = self.window() {
                        window.dispatch_input(input);
                    }
                }
                WindowInput::Ime(event) => self.apply_ime_event(event),
                WindowInput::Back => self.dispatch_back(),
            }
        }
    }

    pub(crate) fn apply_ime_event(&self, event: ImeEvent) {
        if let Some(window) = self.window() {
            window.apply_ime_event(event);
        }
    }

    pub(crate) fn dispatch_back(&self) {
        let handled = self
            .window()
            .map(|window| window.dispatch_back())
            .unwrap_or(true);
        if !handled {
            runtime::finish_activity();
        }
    }
    // -----------------------------------------------------------------------
    // Surface lifecycle
    // -----------------------------------------------------------------------

    fn attach_surface(&self, native: ndk::native_window::NativeWindow) {
        debug!(
            "gpui_android: surface attached ({}x{})",
            native.width(),
            native.height()
        );
        self.update_surface_metrics(&native);
        match self.window() {
            Some(window) => window.attach_surface(native),
            None => {
                *self.pending_native_window.borrow_mut() = Some(native);
                Ok(())
            }
        }
        .unwrap_or_else(|error| {
            warn!("gpui_android: could not attach the surface: {error:#}");
        });
        self.refresh_insets();
        runtime::request_frame_now();
    }

    fn detach_surface(&self) {
        debug!("gpui_android: surface terminated");
        if let Some(window) = self.window() {
            window.detach_surface();
        }
    }

    fn surface_resized(&self) {
        let Some(native) = self.app.native_window() else {
            return;
        };
        self.update_surface_metrics(&native);
        if let Some(window) = self.window() {
            window.set_surface_size(size(
                DevicePixels(native.width()),
                DevicePixels(native.height()),
            ));
        }
        self.notify_resize();
        self.refresh_insets();
        runtime::request_frame_now();
    }

    fn update_surface_metrics(&self, native: &ndk::native_window::NativeWindow) {
        let mut metrics = self.metrics.get();
        metrics.size_px = size(DevicePixels(native.width()), DevicePixels(native.height()));
        metrics.scale_factor = self.scale_factor();
        self.metrics.set(metrics);
        self.display.set_metrics(metrics);
    }

    fn notify_resize(&self) {
        if let Some(window) = self.window() {
            let content_size = window.content_size();
            window.notify_resize(content_size, self.scale_factor());
        }
    }

    pub(crate) fn take_pending_window(&self) -> Option<ndk::native_window::NativeWindow> {
        self.pending_native_window.borrow_mut().take()
    }

    /// Waits (briefly) for the activity's `ANativeWindow`.
    ///
    /// GPUI creates its window from `Platform::run`'s launch closure, which runs
    /// before the first `poll_events` pass, so a surface may not have been
    /// delivered yet. Blocking here for at most two seconds avoids creating a
    /// window that cannot draw, without waiting forever on a backgrounded start.
    pub(crate) fn ensure_surface(&self) {
        if self.pending_native_window.borrow().is_some() || self.app.native_window().is_some() {
            return;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            self.app
                .poll_events(Some(Duration::from_millis(16)), |event| {
                    if let PollEvent::Main(event) = event {
                        self.handle_main_event(event);
                    }
                });
            if self.pending_native_window.borrow().is_some() || self.app.native_window().is_some() {
                break;
            }
        }
    }

    pub(crate) fn request_quit_from_window(&self) {
        self.request_quit();
    }

    // -----------------------------------------------------------------------
    // Incoming platform state
    // -----------------------------------------------------------------------

    fn config_changed(&self) {
        let density = self.app.config().density().unwrap_or(160);
        let scale = (density as f32 / 160.0).max(0.5);
        let mut metrics = self.metrics.get();
        metrics.scale_factor = scale;
        self.metrics.set(metrics);
        self.display.set_metrics(metrics);

        let appearance = appearance_for(&self.app);
        if appearance != self.appearance.get() {
            self.appearance.set(appearance);
            if let Some(window) = self.window() {
                window.set_appearance(appearance);
            }
        }

        notify_platform_callback!(self, displays_changed);
        notify_platform_callback!(self, text_scale_changed);
        self.notify_resize();
        runtime::request_frame_now();
    }

    pub(crate) fn update_insets(&self, insets: InsetsPx) {
        let scale = self.scale_factor();
        let to_px = |value: i32| px(value.max(0) as f32 / scale);
        let window_insets = WindowInsets {
            safe_area: Edges {
                top: to_px(insets.top),
                right: to_px(insets.right),
                bottom: to_px(insets.bottom),
                left: to_px(insets.left),
            },
            ime: Edges {
                top: px(0.0),
                right: px(0.0),
                bottom: to_px(insets.ime_bottom),
                left: px(0.0),
            },
            corner_radii: Corners::default(),
        };
        if let Some(window) = self.window() {
            window.set_insets(window_insets);
        }
    }

    fn refresh_insets(&self) {
        if let Some(insets) = runtime::latest_insets() {
            self.update_insets(insets);
        }
    }

    fn notify_lifecycle(&self, phase: AppLifecyclePhase) {
        if self.lifecycle.get() == phase {
            return;
        }
        self.lifecycle.set(phase);

        if let Some(window) = self.window() {
            match phase {
                AppLifecyclePhase::Active => {
                    window.set_active(true);
                    window.set_visibility(WindowVisibility::Visible);
                }
                AppLifecyclePhase::Inactive | AppLifecyclePhase::Foreground => {
                    window.set_active(false);
                    window.set_visibility(WindowVisibility::Visible);
                }
                AppLifecyclePhase::Background | AppLifecyclePhase::Disconnected => {
                    window.set_active(false);
                    window.set_visibility(WindowVisibility::Hidden);
                }
            }
        }

        notify_platform_callback!(self, lifecycle, phase);
    }

    fn notify_memory_warning(&self) {
        notify_platform_callback!(self, memory_warning);
    }

    fn call_system_sleep(&self) {
        notify_platform_callback!(self, system_sleep);
    }

    fn call_system_wake(&self) {
        notify_platform_callback!(self, system_wake);
    }

    fn request_quit(&self) {
        let mut allowed = true;
        let mut callback = self.callbacks.borrow_mut().quit.take();
        if let Some(callback) = callback.as_mut() {
            allowed = callback();
        }
        self.callbacks.borrow_mut().quit = callback;
        if allowed {
            self.quitting.store(true, Ordering::Release);
            runtime::wake_main_loop();
        }
    }

    fn shutdown(&self) {
        info!("gpui_android: leaving main loop");
        if let Some(window) = self.window() {
            window.prepare_shutdown();
        }
    }
}

fn appearance_for(app: &AndroidApp) -> WindowAppearance {
    use ndk::configuration::UiModeNight;
    match app.config().ui_mode_night() {
        UiModeNight::Yes => WindowAppearance::Dark,
        UiModeNight::No => WindowAppearance::Light,
        _ => WindowAppearance::Light,
    }
}

impl Platform for AndroidPlatform {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Android,
            target: PlatformTarget::Native,
        }
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.inner.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.inner.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.inner.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        let inner = self.inner.clone();
        // The launch callback opens the first window, which needs an
        // ANativeWindow. It is normally already there; keep pumping until it
        // arrives (or the activity dies first).
        while inner.app.native_window().is_none() && inner.pending_native_window.borrow().is_none()
        {
            if inner.quitting.load(Ordering::Acquire) {
                return;
            }
            inner
                .app
                .poll_events(Some(Duration::from_millis(250)), |event| {
                    if let PollEvent::Main(event) = event {
                        inner.handle_main_event(event);
                    }
                });
            runtime::drain_queued_events(&inner);
        }
        on_finish_launching();
        inner.run_event_loop();
    }

    fn quit(&self) {
        self.inner.request_quit();
    }

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<std::ffi::OsString>) {
        // Android owns process lifetime; restarting is a new launch intent from
        // the application, handled in the app layer if it is ever needed.
        warn!("gpui_android: restart() is not supported on Android");
    }

    fn activate(&self, _ignoring_other_apps: bool) {
        // The activity is either resumed or the system will not let us take
        // focus; no-op.
    }

    fn hide(&self) {}

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![self.inner.display.clone() as Rc<dyn PlatformDisplay>]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.inner.display.clone() as Rc<dyn PlatformDisplay>)
    }

    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().displays_changed = Some(callback);
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        *self.inner.active_window.borrow()
    }

    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        self.inner
            .active_window
            .borrow()
            .as_ref()
            .map(|handle| vec![*handle])
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> Result<Box<dyn gpui::PlatformWindow>> {
        // One NativeActivity owns one surface. A second window (File > New
        // Window) would overwrite the first window's shared state and leave
        // the visible one without a renderer, so refuse it before that.
        if self.inner.window.borrow().is_some() {
            anyhow::bail!("Android hosts one window per activity");
        }
        self.inner.ensure_surface();
        let window = AndroidWindow::new(self.inner.clone(), handle, options)?;
        *self.inner.window.borrow_mut() = Some(window.shared());
        *self.inner.active_window.borrow_mut() = Some(handle);
        // A surface that arrived during startup was captured into the pending
        // slot before the event loop could deliver InitWindow. Attach it now,
        // otherwise the window has no renderer and the screen stays black.
        if let Some(native) = self.inner.take_pending_window() {
            self.inner.attach_surface(native);
        }
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        self.inner.appearance.get()
    }

    fn set_window_appearance(&self, appearance: Option<WindowAppearance>) {
        let appearance = appearance.unwrap_or_else(|| appearance_for(&self.inner.app));
        self.inner.appearance.set(appearance);
        if let Some(window) = self.inner.window() {
            window.set_appearance(appearance);
        }
    }

    fn text_scale_factor(&self) -> f32 {
        // Android's `fontScale` is only exposed through `Resources`
        // (`Configuration.fontScale`) on the Java side. The runtime agent can
        // read it through `GpuiBridge` and apply it if system font size should
        // scale the UI. 1.0 matches GPUI's default.
        1.0
    }

    fn on_text_scale_factor_change(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().text_scale_changed = Some(callback);
    }

    fn open_url(&self, url: &str) {
        runtime::open_url(url);
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        let pending = std::mem::take(&mut self.inner.callbacks.borrow_mut().pending_open_urls);
        self.inner.callbacks.borrow_mut().open_urls = Some(callback);
        if !pending.is_empty() {
            let mut callback = self.inner.callbacks.borrow_mut().open_urls.take();
            if let Some(callback) = callback.as_mut() {
                callback(pending);
            }
            self.inner.callbacks.borrow_mut().open_urls = callback;
        }
    }

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        // Deep links are declared in AndroidManifest.xml, not at runtime.
        Task::ready(Err(anyhow!(
            "android url schemes are declared in the manifest"
        )))
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        runtime::pick_paths(
            options.files,
            options.directories,
            options.multiple,
            options.prompt.map(|prompt| prompt.to_string()),
        )
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let inner = runtime::prompt_for_new_path(suggested_name.map(str::to_owned));
        let (sender, receiver) = oneshot::channel();
        self.inner
            .foreground_executor
            .spawn(async move {
                let result: Result<Option<PathBuf>> = match inner.await {
                    Ok(Ok(Some(mut paths))) => Ok(paths.pop()),
                    Ok(Ok(None)) => Ok(None),
                    Ok(Err(error)) => Err(error),
                    Err(error) => Err(anyhow!("path picker cancelled: {error}")),
                };
                let _ = sender.send(result);
            })
            .detach();
        receiver
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, _path: &Path) {
        // Android has no "reveal in file manager" contract; that would need a
        // document URI, which the port does not track yet.
    }

    fn open_with_system(&self, path: &Path) {
        if let Some(url) = path.to_str() {
            runtime::open_url(url);
        }
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.inner.callbacks.borrow_mut().quit = Some(callback);
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().reopen = Some(callback);
    }

    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().system_sleep = Some(callback);
    }

    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().system_wake = Some(callback);
    }

    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>) {
        self.inner.callbacks.borrow_mut().lifecycle = Some(callback);
    }

    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().memory_warning = Some(callback);
    }

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {
        // Android has no application menu bar.
    }

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        self.inner.callbacks.borrow_mut().app_menu_action = Some(callback);
    }

    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().will_open_app_menu = Some(callback);
    }

    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        self.inner.callbacks.borrow_mut().validate_app_menu_command = Some(callback);
    }

    fn debug_state(&self) -> serde_json::Value {
        let metrics = self.inner.metrics.get();
        serde_json::json!({
            "platform": "android",
            "lifecycle": format!("{:?}", self.inner.lifecycle.get()),
            "resumed": self.inner.resumed.get(),
            "surface": self.inner.window().map(|window| window.debug_state()),
            "scale_factor": metrics.scale_factor,
            "size_px": [metrics.size_px.width.0, metrics.size_px.height.0],
        })
    }

    fn thermal_state(&self) -> ThermalState {
        self.inner.thermal_state.get()
    }

    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().thermal_changed = Some(callback);
    }

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<ActivityGuard>> {
        runtime::set_keep_screen_on(true);
        Task::ready(Ok(ActivityGuard::new(|| {
            runtime::set_keep_screen_on(false)
        })))
    }

    fn power_mode(&self) -> PowerMode {
        // Android exposes power save mode through `PowerManager`; the runtime
        // agent can wire `isPowerSaveMode()` here when it matters.
        PowerMode::Unknown
    }

    fn on_power_mode_change(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().power_mode_changed = Some(callback);
    }

    fn set_app_identity(&self, _identifier: &str, _name: &str) {
        // Identity comes from the manifest's applicationId/label.
    }

    fn show_system_notification(&self, notification: SystemNotification) {
        debug!(
            "gpui_android: notifications are not implemented yet (tag {:?}, title {:?})",
            notification.tag, notification.title
        );
    }

    fn on_system_notification_response(
        &self,
        callback: Box<dyn FnMut(SystemNotificationResponse)>,
    ) {
        self.inner.callbacks.borrow_mut().notification_response = Some(callback);
    }

    fn compositor_name(&self) -> &'static str {
        "android"
    }

    fn app_path(&self) -> Result<PathBuf> {
        self.inner
            .app
            .internal_data_path()
            .ok_or_else(|| anyhow!("android internal data path is unavailable"))
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf> {
        // Bundled executables live in the APK's native library directory; the
        // runtime agent must extract and chmod them before use.
        let base = self.app_path()?;
        Err(anyhow!(
            "auxiliary executables are not supported on Android (looked for {})",
            base.join("../lib").join(name).display()
        ))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {
        // Touch platforms have no pointer to style.
    }

    fn hide_cursor_until_mouse_moves(&self) {
        self.inner.cursor_visible.set(false);
    }

    fn is_cursor_visible(&self) -> bool {
        self.inner.cursor_visible.get()
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        runtime::clipboard_text()
            .or_else(|| self.inner.clipboard_fallback.borrow().clone())
            .map(ClipboardItem::new_string)
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(text) = item.text() {
            runtime::set_clipboard_text(&text);
            *self.inner.clipboard_fallback.borrow_mut() = Some(text);
        }
        // Image clipboard entries are not supported: Android's ClipboardManager
        // can hold them, but the port has no image paste target yet.
    }

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Err(anyhow!(
            "credential storage is not implemented on Android; use the app's settings store"
        )))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Err(anyhow!(
            "credential storage is not implemented on Android; use the app's settings store"
        )))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow!(
            "credential storage is not implemented on Android; use the app's settings store"
        )))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(AndroidKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        keyboard::keyboard_mapper()
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.inner.callbacks.borrow_mut().keyboard_layout_changed = Some(callback);
    }
}

/// Logical size of a physical-pixel rectangle.
pub(crate) fn logical_size(size_px: Size<DevicePixels>, scale_factor: f32) -> Size<gpui::Pixels> {
    let scale = if scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    size(
        px(size_px.width.0 as f32 / scale),
        px(size_px.height.0 as f32 / scale),
    )
}
