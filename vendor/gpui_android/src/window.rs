//! The activity's single window: a wgpu surface on the `ANativeWindow`, the
//! GPUI platform callbacks, and input/IME dispatch.
//!
//! # Surface lifetime
//!
//! Android owns the native window. It appears on `MainEvent::InitWindow` and is
//! destroyed on `MainEvent::TerminateWindow` (backgrounding, rotation). The
//! wgpu renderer is *not* recreated: `unconfigure_surface` releases only the
//! surface while the device, pipelines and glyph atlas stay alive, and
//! `replace_surface` binds the next `ANativeWindow` without re-uploading cached
//! textures. Recreating the renderer instead would cost a full device init and
//! lose the atlas on every rotation.
//!
//! # Frames
//!
//! GPUI asks for frames through `schedule_frame`; the window forwards that to
//! Android's `Choreographer` (through the Java bridge) only while it is visible
//! and has a configured surface. Without the bridge it falls back to a looper
//! wake, paced by the main loop.

use std::{cell::RefCell, ffi::c_void, fmt, rc::Rc, time::Instant};

use anyhow::{anyhow, Result};
use gpui::{
    px, size, AnyWindowHandle, Bounds, Capslock, DevicePixels, DispatchEventResult, GpuSpecs,
    Modifiers, Pixels, PlatformAtlas, PlatformDisplay, PlatformInput, PlatformInputHandler,
    PlatformWindow, Point, PromptButton, PromptLevel, RequestFrameOptions, Scene, Size,
    TouchPhase, WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowControls, WindowInsets, WindowParams, WindowVisibility,
};
use gpui_wgpu::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
use log::{debug, info, warn};
use ndk::native_window::NativeWindow;
use raw_window_handle as rwh;

use crate::{
    platform::{logical_size, AndroidPlatformInner},
    runtime::{self, ImeEvent},
};

/// A raw `ANativeWindow*` for `raw-window-handle` and wgpu.
///
/// The pointer is owned by the Android runtime and valid between `InitWindow`
/// and `TerminateWindow`. The window state only builds one while it holds an
/// acquired `NativeWindow`, and the wgpu surface is torn down in
/// `detach_surface` before the runtime releases it.
#[derive(Clone, Copy)]
struct RawWindow {
    window: *mut c_void,
}

// SAFETY: `ANativeWindow` is reference counted and its acquire/release and
// surface-creation entry points are thread safe. wgpu only uses the handle to
// create a Vulkan/GL surface; the marker impls satisfy its `Send + Sync + Clone`
// bound for that call. Access to the pointer itself is confined to the
// window's `RefCell`, which is main-thread only.
unsafe impl Send for RawWindow {}
unsafe impl Sync for RawWindow {}

impl RawWindow {
    fn new(native: &NativeWindow) -> Self {
        Self {
            window: native.ptr().as_ptr().cast(),
        }
    }
}

impl fmt::Debug for RawWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawWindow")
            .field("window", &self.window)
            .finish()
    }
}

impl rwh::HasWindowHandle for RawWindow {
    fn window_handle(&self) -> std::result::Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let window = std::ptr::NonNull::new(self.window).ok_or(rwh::HandleError::Unavailable)?;
        let handle = rwh::AndroidNdkWindowHandle::new(window);
        // SAFETY: the `ANativeWindow` outlives the borrow; the surface is
        // destroyed before the runtime releases it.
        Ok(unsafe { rwh::WindowHandle::borrow_raw(handle.into()) })
    }
}

impl rwh::HasDisplayHandle for RawWindow {
    fn display_handle(&self) -> std::result::Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        let handle = rwh::AndroidDisplayHandle::new();
        // SAFETY: Android's display handle is a marker with no resources.
        Ok(unsafe { rwh::DisplayHandle::borrow_raw(handle.into()) })
    }
}

/// Invokes a registered window callback without holding the `RefCell` borrow
/// while user code runs, then restores it.
macro_rules! notify_window_callback {
    ($window:expr, $field:ident $(, $arg:expr)* $(,)?) => {{
        let mut callback = $window.callbacks.borrow_mut().$field.take();
        if let Some(callback) = callback.as_mut() {
            callback($($arg),*);
        }
        $window.callbacks.borrow_mut().$field = callback;
    }};
}

#[derive(Default)]
pub(crate) struct WindowCallbacks {
    request_frame: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    input: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    active_status_changed: Option<Box<dyn FnMut(bool)>>,
    visibility_changed: Option<Box<dyn FnMut(WindowVisibility)>>,
    hover_status_changed: Option<Box<dyn FnMut(bool)>>,
    resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    moved: Option<Box<dyn FnMut()>>,
    display_changed: Option<Box<dyn FnMut()>>,
    should_close: Option<Box<dyn FnMut() -> bool>>,
    hit_test_window_control: Option<Box<dyn FnMut() -> Option<WindowControlArea>>>,
    close: Option<Box<dyn FnOnce()>>,
    appearance_changed: Option<Box<dyn FnMut()>>,
    button_layout_changed: Option<Box<dyn FnMut()>>,
    insets_changed: Option<Box<dyn FnMut(WindowInsets)>>,
    visual_viewport_changed: Option<Box<dyn FnMut()>>,
}

struct SurfaceState {
    /// Present while the runtime owns an `ANativeWindow`; `None` after
    /// `TerminateWindow`, with the renderer kept for a fast resume.
    native: Option<NativeWindow>,
    renderer: WgpuRenderer,
    size_px: Size<DevicePixels>,
}

struct WindowState {
    bounds: Bounds<Pixels>,
    window_bounds: WindowBounds,
    scale_factor: f32,
    appearance: WindowAppearance,
    background_appearance: WindowBackgroundAppearance,
    visibility: WindowVisibility,
    active: bool,
    hovered: bool,
    input_handler: Option<PlatformInputHandler>,
    insets: WindowInsets,
    mouse_position: Point<Pixels>,
    modifiers: Modifiers,
    capslock: Capslock,
    back_handler: Option<Box<dyn FnMut()>>,
    back_enabled: bool,
    surface: Option<SurfaceState>,
    last_present: Option<Instant>,
}

impl WindowState {
    /// The visible viewport: the window minus the IME.
    fn visual_viewport(&self) -> Bounds<Pixels> {
        let width = self.bounds.size.width;
        let available = self.bounds.size.height - self.insets.ime.bottom;
        let height = if available > px(0.0) {
            available
        } else {
            px(0.0)
        };
        Bounds::new(Point::default(), size(width, height))
    }
}

pub(crate) struct AndroidWindowShared {
    inner: Rc<AndroidPlatformInner>,
    handle: AnyWindowHandle,
    state: RefCell<WindowState>,
    callbacks: RefCell<WindowCallbacks>,
    gpu_context: GpuContext,
}

pub struct AndroidWindow {
    shared: Rc<AndroidWindowShared>,
}

impl AndroidWindow {
    pub(crate) fn new(
        inner: Rc<AndroidPlatformInner>,
        handle: AnyWindowHandle,
        params: WindowParams,
    ) -> Result<Self> {
        let scale_factor = inner.scale_factor();
        let mut bounds = params.bounds;
        if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
            // A zero-sized window cannot be rendered. This only happens when the
            // display has not reported metrics; pick a phone-shaped default.
            bounds.size = size(px(360.0), px(640.0));
        }

        let appearance = inner.appearance.get();
        let shared = Rc::new(AndroidWindowShared {
            inner,
            handle,
            state: RefCell::new(WindowState {
                bounds,
                window_bounds: WindowBounds::Windowed(bounds),
                scale_factor,
                appearance,
                background_appearance: WindowBackgroundAppearance::Opaque,
                visibility: WindowVisibility::Visible,
                active: false,
                hovered: false,
                input_handler: None,
                insets: WindowInsets::default(),
                mouse_position: Point::default(),
                modifiers: Modifiers::none(),
                capslock: Capslock::default(),
                back_handler: None,
                back_enabled: false,
                surface: None,
                last_present: None,
            }),
            callbacks: RefCell::new(WindowCallbacks::default()),
            gpu_context: Rc::new(RefCell::new(None)),
        });

        // The platform waited for an `ANativeWindow` in `open_window`; prefer
        // the pre-captured one and fall back to the runtime accessor.
        let native = shared
            .inner
            .take_pending_window()
            .or_else(|| shared.inner.app.native_window());
        let Some(native) = native else {
            return Err(anyhow!(
                "gpui_android: cannot open a window without an ANativeWindow (app is backgrounded?)"
            ));
        };

        shared.attach_surface(native)?;
        Ok(Self { shared })
    }

    pub(crate) fn shared(&self) -> Rc<AndroidWindowShared> {
        self.shared.clone()
    }
}

impl AndroidWindowShared {
    fn surface_config(size_px: Size<DevicePixels>) -> WgpuSurfaceConfig {
        WgpuSurfaceConfig {
            size: size_px,
            // The activity window is opaque; transparency would force a
            // compositing path phones do not need for an editor.
            transparent: false,
            // Triple buffering avoids blocking in `get_current_texture()` across
            // surface transitions; wgpu falls back to FIFO when unsupported.
            preferred_present_mode: Some(gpui_wgpu::wgpu::PresentMode::Mailbox),
        }
    }

    /// Binds a new `ANativeWindow`, creating the renderer on first use and
    /// replacing only the surface afterwards.
    pub(crate) fn attach_surface(&self, native: NativeWindow) -> Result<()> {
        let size_px = size(DevicePixels(native.width()), DevicePixels(native.height()));
        let scale = self.inner.scale_factor();
        let logical = logical_size(size_px, scale);

        {
            let mut state = self.state.borrow_mut();
            state.scale_factor = scale;
            state.bounds = Bounds::new(Point::default(), logical);
            state.window_bounds = WindowBounds::Windowed(state.bounds);
        }

        let raw = RawWindow::new(&native);
        let config = Self::surface_config(size_px);

        if self.state.borrow().surface.is_some() {
            let instance = self
                .gpu_context
                .borrow()
                .as_ref()
                .map(|context| context.instance.clone())
                .ok_or_else(|| anyhow!("gpui_android: GPU context disappeared during resume"))?;
            let mut state = self.state.borrow_mut();
            let surface = state.surface.as_mut().expect("checked above");
            surface.renderer.replace_surface(&raw, config, &instance)?;
            surface.native = Some(native);
            surface.size_px = size_px;
        } else {
            let renderer = WgpuRenderer::new(self.gpu_context.clone(), &raw, config, None)?;
            let mut state = self.state.borrow_mut();
            state.surface = Some(SurfaceState {
                native: Some(native),
                renderer,
                size_px,
            });
        }

        self.update_visual_viewport();
        self.request_frame_from_platform();
        info!(
            "gpui_android: window surface ready ({})",
            format_size(size_px)
        );
        Ok(())
    }

    /// Releases the wgpu surface and the native window while keeping the GPU
    /// device, pipelines and atlas for the next resume.
    pub(crate) fn detach_surface(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(surface) = state.surface.as_mut() {
            surface.renderer.unconfigure_surface();
            surface.native = None;
        }
        state.last_present = None;
        drop(state);
        self.set_visibility(WindowVisibility::Hidden);
    }

    pub(crate) fn set_surface_size(&self, size_px: Size<DevicePixels>) {
        let scale = self.inner.scale_factor();
        let logical = logical_size(size_px, scale);
        {
            let mut state = self.state.borrow_mut();
            state.scale_factor = scale;
            state.bounds = Bounds::new(Point::default(), logical);
            state.window_bounds = WindowBounds::Windowed(state.bounds);
            if let Some(surface) = state.surface.as_mut() {
                surface.size_px = size_px;
                // Reconfigures the existing surface, or records the size for the
                // next `replace_surface` while unconfigured.
                surface.renderer.update_drawable_size(size_px);
            }
        }
        self.update_visual_viewport();
        self.request_frame_from_platform();
    }

    fn update_visual_viewport(&self) {
        notify_window_callback!(self, visual_viewport_changed);
    }

    pub(crate) fn content_size(&self) -> Size<Pixels> {
        self.state.borrow().bounds.size
    }

    pub(crate) fn set_active(&self, active: bool) {
        let changed = {
            let mut state = self.state.borrow_mut();
            let changed = state.active != active;
            state.active = active;
            changed
        };
        if changed {
            notify_window_callback!(self, active_status_changed, active);
        }
    }

    pub(crate) fn set_hovered(&self, hovered: bool) {
        let changed = {
            let mut state = self.state.borrow_mut();
            let changed = state.hovered != hovered;
            state.hovered = hovered;
            changed
        };
        if changed {
            notify_window_callback!(self, hover_status_changed, hovered);
        }
    }

    pub(crate) fn set_visibility(&self, visibility: WindowVisibility) {
        let changed = {
            let mut state = self.state.borrow_mut();
            let changed = state.visibility != visibility;
            state.visibility = visibility;
            changed
        };
        if changed {
            notify_window_callback!(self, visibility_changed, visibility);
        }
    }

    pub(crate) fn set_appearance(&self, appearance: WindowAppearance) {
        {
            let mut state = self.state.borrow_mut();
            if state.appearance == appearance {
                return;
            }
            state.appearance = appearance;
        }
        notify_window_callback!(self, appearance_changed);
        self.request_frame_from_platform();
    }

    pub(crate) fn set_insets(&self, insets: WindowInsets) {
        {
            let mut state = self.state.borrow_mut();
            if state.insets == insets {
                return;
            }
            state.insets = insets.clone();
        }
        self.update_visual_viewport();
        notify_window_callback!(self, insets_changed, insets);
        self.request_frame_from_platform();
    }

    pub(crate) fn notify_resize(&self, size: Size<Pixels>, scale_factor: f32) {
        notify_window_callback!(self, resize, size, scale_factor);
    }

    /// Applies a Java `InputConnection` operation to the focused text input.
    pub(crate) fn apply_ime_event(&self, event: ImeEvent) {
        let mut stored = { self.state.borrow_mut().input_handler.take() };
        let Some(handler) = stored.as_mut() else {
            debug!("gpui_android: IME event without an active input handler");
            return;
        };

        match event {
            ImeEvent::Commit(text) => {
                // `commitText` replaces the composing/selected region and ends
                // the composition.
                handler.replace_text_in_range(None, &text);
                handler.unmark_text();
            }
            ImeEvent::SetComposing { text, start, end } => {
                // Android's composing offsets are relative to `text`; GPUI marks
                // the inserted text itself, so the offsets are advisory here.
                let _ = (start, end);
                handler.replace_and_mark_text_in_range(None, &text, None);
            }
            ImeEvent::FinishComposing => handler.unmark_text(),
            ImeEvent::DeleteSurrounding { before, after } => {
                let selection = handler.selected_text_range(false);
                let length = handler.text_length_utf16().unwrap_or(0);
                if let Some(selection) = selection {
                    let start = selection.range.start.saturating_sub(before.max(0) as usize);
                    let end = selection
                        .range
                        .end
                        .saturating_add(after.max(0) as usize)
                        .min(length);
                    if start < end {
                        handler.replace_text_in_range(Some(start..end), "");
                    }
                }
            }
            ImeEvent::EditorAction(action) => {
                // IME_ACTION_DONE / GO / SEARCH behave like Enter for the input
                // handler; GPUI turns that into the field's submit action.
                const IME_ACTION_GO: i32 = 2;
                const IME_ACTION_SEARCH: i32 = 3;
                const IME_ACTION_DONE: i32 = 6;
                if matches!(action, IME_ACTION_GO | IME_ACTION_SEARCH | IME_ACTION_DONE) {
                    handler.replace_text_in_range(None, "\n");
                }
            }
        }

        self.state.borrow_mut().input_handler = stored;
    }

    pub(crate) fn dispatch_input(&self, input: PlatformInput) {
        // Keep the window's view of pointer/modifier state in sync; GPUI gets
        // the events too, but `mouse_position`/`modifiers` are queried through
        // `PlatformWindow`.
        match &input {
            PlatformInput::ModifiersChanged(event) => {
                let mut state = self.state.borrow_mut();
                state.modifiers = event.modifiers;
                state.capslock = event.capslock;
            }
            PlatformInput::MouseMove(event) => {
                self.state.borrow_mut().mouse_position = event.position;
            }
            PlatformInput::MouseDown(event) => {
                self.state.borrow_mut().mouse_position = event.position;
            }
            PlatformInput::MouseUp(event) => {
                self.state.borrow_mut().mouse_position = event.position;
            }
            PlatformInput::Touch(event) => {
                self.state.borrow_mut().mouse_position = event.position;
            }
            _ => {}
        }

        let t_callback = std::time::Instant::now();
        let mut callback = self.callbacks.borrow_mut().input.take();
        let propagate = match callback.as_mut() {
            Some(callback) => callback(input.clone()).propagate,
            None => true,
        };
        self.callbacks.borrow_mut().input = callback;
        let callback_us = t_callback.elapsed().as_micros();

        // Typed characters. As on X11 and Wayland, the app's key handling runs
        // first; if it leaves the event propagating and only Shift is held,
        // the character goes to the focused text field. Without this, every
        // printable key is dropped: RSCode resolves keys itself and never asks
        // GPUI to type them.
        let mut insert_us = 0;
        if propagate {
            if let PlatformInput::KeyDown(event) = &input {
                if event.keystroke.modifiers.is_subset_of(&Modifiers::shift()) {
                    if let Some(key_char) = event.keystroke.key_char.as_ref() {
                        let t_insert = std::time::Instant::now();
                        let handler = self.state.borrow_mut().input_handler.take();
                        if let Some(mut handler) = handler {
                            handler.replace_text_in_range(None, key_char);
                            self.state.borrow_mut().input_handler = Some(handler);
                        }
                        insert_us = t_insert.elapsed().as_micros();
                    }
                }
            }
        }

        // Tapping a text field must summon the soft keyboard. RSCode never
        // calls `request_virtual_keyboard` itself (a desktop habit: focusing
        // is enough there), so do it here on tap release while a text input
        // is registered. Mouse and trackpad taps are excluded: they mean a
        // physical keyboard is in use.
        // Temporary info log: confirms the tap-to-keyboard path fires (see STATUS).
        if let PlatformInput::Touch(event) = &input {
            if matches!(event.phase, TouchPhase::Ended)
                && self.state.borrow().input_handler.is_some()
            {
                log::info!("gpui_android: tap on text input, requesting keyboard");
                self.inner.app.show_soft_input(true);
                runtime::set_soft_input_visible(true);
            }
        }

        if callback_us + insert_us > 25_000 {
            log::warn!(
                "gpui_android: slow input dispatch: app-callback {}us, text-insert {}us",
                callback_us,
                insert_us
            );
        }

        // Input almost always invalidates the frame.
        self.request_frame_from_platform();
    }

    /// Delivers the system back action. Returns whether GPUI consumed it;
    /// otherwise the caller finishes the activity, as the system would.
    pub(crate) fn dispatch_back(&self) -> bool {
        let enabled = self.state.borrow().back_enabled;
        if enabled {
            let mut handler = self.state.borrow_mut().back_handler.take();
            let handled = handler.is_some();
            if let Some(handler) = handler.as_mut() {
                handler();
            }
            self.state.borrow_mut().back_handler = handler;
            return handled;
        }

        // Nothing handles back: ask the app whether the window may close.
        let mut callback = self.callbacks.borrow_mut().should_close.take();
        let should_close = callback.as_mut().map(|callback| callback()).unwrap_or(true);
        self.callbacks.borrow_mut().should_close = callback;
        should_close
    }

    fn is_presentable(&self) -> bool {
        let state = self.state.borrow();
        matches!(state.visibility, WindowVisibility::Visible)
            && state
                .surface
                .as_ref()
                .is_some_and(|surface| surface.native.is_some())
    }

    pub(crate) fn request_platform_frame(&self) {
        self.request_frame_from_platform();
    }

    fn request_frame_from_platform(&self) {
        if !self.is_presentable() {
            return;
        }
        let mut callback = self.callbacks.borrow_mut().request_frame.take();
        if let Some(callback) = callback.as_mut() {
            callback(RequestFrameOptions {
                require_presentation: true,
                force_render: false,
                ..Default::default()
            });
        }
        self.callbacks.borrow_mut().request_frame = callback;
    }

    pub(crate) fn prepare_shutdown(&self) {
        let close = self.callbacks.borrow_mut().close.take();
        if let Some(close) = close {
            close();
        }
        let mut state = self.state.borrow_mut();
        if let Some(surface) = state.surface.as_mut() {
            surface.renderer.destroy();
            surface.native = None;
        }
        state.surface = None;
    }

    pub(crate) fn debug_state(&self) -> serde_json::Value {
        let state = self.state.borrow();
        let (surface, surface_size) = match state.surface.as_ref() {
            Some(surface) => (
                surface.native.is_some(),
                [surface.size_px.width.0, surface.size_px.height.0],
            ),
            None => (false, [0, 0]),
        };
        serde_json::json!({
            "size": [f32::from(state.bounds.size.width), f32::from(state.bounds.size.height)],
            "scale_factor": state.scale_factor,
            "visibility": format!("{:?}", state.visibility),
            "active": state.active,
            "surface": surface,
            "surface_px": surface_size,
            "ime_inset": f32::from(state.insets.ime.bottom),
            "handle": format!("{:?}", self.handle),
        })
    }
}

fn format_size(size_px: Size<DevicePixels>) -> String {
    format!("{}x{}", size_px.width.0, size_px.height.0)
}

impl rwh::HasWindowHandle for AndroidWindow {
    fn window_handle(&self) -> std::result::Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let state = self.shared.state.borrow();
        let native = state
            .surface
            .as_ref()
            .and_then(|surface| surface.native.as_ref())
            .ok_or(rwh::HandleError::Unavailable)?;
        let window = std::ptr::NonNull::new(native.ptr().as_ptr().cast())
            .ok_or(rwh::HandleError::Unavailable)?;
        let handle = rwh::AndroidNdkWindowHandle::new(window);
        // SAFETY: the `ANativeWindow` is held by the window state for at least
        // as long as the returned handle can be used.
        Ok(unsafe { rwh::WindowHandle::borrow_raw(handle.into()) })
    }
}

impl rwh::HasDisplayHandle for AndroidWindow {
    fn display_handle(&self) -> std::result::Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        let handle = rwh::AndroidDisplayHandle::new();
        // SAFETY: Android's display handle is a marker with no resources.
        Ok(unsafe { rwh::DisplayHandle::borrow_raw(handle.into()) })
    }
}

impl PlatformWindow for AndroidWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.shared.state.borrow().bounds
    }

    fn is_maximized(&self) -> bool {
        false
    }

    fn window_bounds(&self) -> WindowBounds {
        self.shared.state.borrow().window_bounds
    }

    fn content_size(&self) -> Size<Pixels> {
        self.shared.content_size()
    }

    fn visual_viewport_bounds(&self) -> Bounds<Pixels> {
        self.shared.state.borrow().visual_viewport()
    }

    fn resize(&mut self, new_size: Size<Pixels>) {
        let mut state = self.shared.state.borrow_mut();
        state.bounds = Bounds::new(Point::default(), new_size);
        state.window_bounds = WindowBounds::Windowed(state.bounds);
    }

    fn scale_factor(&self) -> f32 {
        self.shared.state.borrow().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        self.shared.state.borrow().appearance
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.shared.inner.display.clone() as Rc<dyn PlatformDisplay>)
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.shared.state.borrow().mouse_position
    }

    fn modifiers(&self) -> Modifiers {
        self.shared.state.borrow().modifiers
    }

    fn capslock(&self) -> Capslock {
        self.shared.state.borrow().capslock
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.shared.state.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.shared.state.borrow_mut().input_handler.take()
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        // Android dialogs are Activity-owned. `GpuiBridge` can implement this
        // with `AlertDialog`; until then GPUI falls back to an in-app prompt.
        None
    }

    fn activate(&self) {
        // The activity already has focus when it receives input.
    }

    fn is_active(&self) -> bool {
        self.shared.state.borrow().active
    }

    fn visibility(&self) -> WindowVisibility {
        self.shared.state.borrow().visibility
    }

    fn is_hovered(&self) -> bool {
        self.shared.state.borrow().hovered
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.shared.state.borrow().background_appearance
    }

    fn set_title(&mut self, title: &str) {
        // The activity label comes from the manifest; changing it at runtime
        // would be an `Activity.setTitle` JNI call owned by the app layer.
        debug!("gpui_android: set_title({title:?}) ignored");
    }

    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance) {
        self.shared.state.borrow_mut().background_appearance = background_appearance;
    }

    fn minimize(&self) {
        // Moving the task to the background is the Android equivalent, and the
        // activity handles it when the user presses Home or Back.
    }

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {
        // Fullscreen follows the activity's system-UI flags (set in
        // `GpuiActivity`), not a window-level request.
    }

    fn is_fullscreen(&self) -> bool {
        true
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        let shared = self.shared.clone();
        let waker: Rc<dyn Fn()> = Rc::new(move || {
            if shared.is_presentable() {
                runtime::schedule_frame();
            }
        });
        Some(waker)
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.shared.callbacks.borrow_mut().request_frame = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.shared.callbacks.borrow_mut().input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.shared.callbacks.borrow_mut().active_status_changed = Some(callback);
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.shared.callbacks.borrow_mut().visibility_changed = Some(callback);
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.shared.callbacks.borrow_mut().hover_status_changed = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.shared.callbacks.borrow_mut().resize = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.shared.callbacks.borrow_mut().moved = Some(callback);
    }

    fn on_display_changed(&self, callback: Box<dyn FnMut()>) {
        self.shared.callbacks.borrow_mut().display_changed = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.shared.callbacks.borrow_mut().should_close = Some(callback);
    }

    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
        self.shared.callbacks.borrow_mut().hit_test_window_control = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.shared.callbacks.borrow_mut().close = Some(callback);
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.shared.callbacks.borrow_mut().appearance_changed = Some(callback);
    }

    fn on_button_layout_changed(&self, callback: Box<dyn FnMut()>) {
        self.shared.callbacks.borrow_mut().button_layout_changed = Some(callback);
    }

    fn on_insets_changed(&self, callback: Box<dyn FnMut(WindowInsets)>) {
        self.shared.callbacks.borrow_mut().insets_changed = Some(callback);
    }

    fn on_visual_viewport_changed(&self, callback: Box<dyn FnMut()>) {
        self.shared.callbacks.borrow_mut().visual_viewport_changed = Some(callback);
    }

    fn prepare_frame(&self) -> bool {
        // Geometry is sampled from state updated by the platform callbacks;
        // nothing is queried here.
        false
    }

    fn draw(&self, scene: &Scene) {
        let needs_redraw;
        let presented;
        {
            let mut state = self.shared.state.borrow_mut();
            let Some(surface) = state.surface.as_mut() else {
                return;
            };
            let Some(native) = surface.native.as_ref() else {
                return;
            };

            if surface.renderer.device_lost() {
                let raw = RawWindow::new(native);
                match surface.renderer.recover(&raw) {
                    Ok(()) => debug!("gpui_android: recovered the GPU device"),
                    Err(error) => warn!("gpui_android: GPU recovery failed: {error:#}"),
                }
                drop(state);
                runtime::schedule_frame();
                return;
            }

            presented = surface.renderer.draw(scene);
            needs_redraw = surface.renderer.needs_redraw();
        }

        if presented {
            self.shared.state.borrow_mut().last_present = Some(Instant::now());
        }
        if needs_redraw {
            runtime::schedule_frame();
        }
    }

    fn schedule_frame(&self) {
        if !self.shared.is_presentable() {
            return;
        }
        runtime::schedule_frame();
    }

    fn sprite_atlas(&self) -> std::sync::Arc<dyn PlatformAtlas> {
        let state = self.shared.state.borrow();
        let surface = state
            .surface
            .as_ref()
            .expect("the renderer is created before the window is handed to GPUI");
        surface.renderer.sprite_atlas().clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        // Phone screens are high-DPI and rotate often; grayscale antialiasing
        // avoids colour fringes and the extra atlas format.
        false
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.shared
            .state
            .borrow()
            .surface
            .as_ref()
            .and_then(|surface| surface.renderer.gpu_specs())
    }

    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {
        // Android's IME only needs the location of its input view, which the
        // hidden `EditText` in `GpuiBridge` owns. Cursor-following candidates
        // are not exposed through the NDK.
    }

    fn insets(&self) -> WindowInsets {
        self.shared.state.borrow().insets.clone()
    }

    fn set_back_handler(&self, callback: Box<dyn FnMut()>) {
        self.shared.state.borrow_mut().back_handler = Some(callback);
    }

    fn set_back_enabled(&self, enabled: bool) {
        self.shared.state.borrow_mut().back_enabled = enabled;
        runtime::set_back_enabled(enabled);
    }

    fn show_soft_keyboard(&self) {
        self.shared.inner.app.show_soft_input(true);
        runtime::set_soft_input_visible(true);
    }

    fn hide_soft_keyboard(&self) {
        self.shared.inner.app.hide_soft_input(false);
        runtime::set_soft_input_visible(false);
    }

    fn text_input_state_changed(&self, _change: gpui::TextInputStateChange) {
        // The Java InputConnection mirrors the handler's state on every edit, so
        // no extra notification is needed on Android.
    }

    fn window_controls(&self) -> WindowControls {
        WindowControls {
            fullscreen: false,
            maximize: false,
            minimize: false,
            window_menu: false,
        }
    }

    fn window_decorations(&self) -> gpui::Decorations {
        gpui::Decorations::Server
    }

    fn debug_state(&self) -> serde_json::Value {
        self.shared.debug_state()
    }

    fn play_system_bell(&self) {
        // A bell would be a Java `View.playSoundEffect` (or a short vibration);
        // the app layer can wire it if terminal input needs it.
    }
}
