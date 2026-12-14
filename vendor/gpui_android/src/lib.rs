//! Android platform backend for [GPUI](gpui), for `target_os = "android"`.
//!
//! This crate is the "platform backend" layer of the RSCode Android port: it
//! implements [`gpui::Platform`] and [`gpui::PlatformWindow`] on top of
//! `android-activity` (NativeActivity) and `gpui_wgpu` (wgpu on the
//! `ANativeWindow`, Vulkan with a GL/GLES fallback).
//!
//! # How it is used
//!
//! The application crate owns `android_main` through [`android_main!`] and
//! builds its GPUI application with [`new_platform`] instead of the desktop
//! `Application::new`:
//!
//! ```ignore
//! gpui_android::android_main!(my_app::main);
//!
//! // my_app::main, patched for Android
//! fn main() {
//!     let platform = gpui_android::new_platform().expect("android platform");
//!     gpui::Application::with_platform(platform).run(...)
//! }
//! ```
//!
//! # Threading
//!
//! * `android_main` runs on the Rust main thread; GPUI's foreground executor
//!   lives there. The Android looper drives that thread through
//!   `AndroidApp::poll_events` (see [`platform`] and [`runtime`]).
//! * Background work runs on a small pool of worker threads.
//! * Timers run on a dedicated timer thread and post back through the
//!   dispatcher, mirroring `gpui_linux`.
//! * JNI callbacks from Java (Choreographer, `InputConnection`, SAF results)
//!   arrive on the JVM UI thread. They only touch the thread-safe queue in
//!   [`runtime`] and wake the looper.
//!
//! # What is stubbed
//!
//! Java-dependent hooks (`jni_bridge`) fail soft when the companion
//! `GpuiBridge` class is missing: clipboard falls back to an in-process buffer,
//! SAF path pickers return an error, and frame pacing falls back to the looper.
//! See `README.md` for the exact list.

#![cfg(target_os = "android")]
#![allow(clippy::too_many_arguments)]

mod dispatcher;
mod display;
mod input;
mod jni_bridge;
mod keyboard;
mod platform;
mod queue;
mod runtime;
mod text_system;
mod window;

pub use android_activity::AndroidApp;
pub use platform::AndroidPlatform;
pub use runtime::{init, shutdown};

/// Builds the Android platform for [`gpui::Application::with_platform`].
///
/// Call this from the patched application `main`, which itself must run inside
/// [`init`] (see [`android_main!`]).
pub fn new_platform() -> anyhow::Result<std::rc::Rc<dyn gpui::Platform>> {
    let platform: std::rc::Rc<dyn gpui::Platform> = runtime::new_platform()?;
    Ok(platform)
}

thread_local! {
    /// The one platform this thread (GPUI's main thread) created.
    static CURRENT: std::cell::RefCell<Option<std::rc::Rc<dyn gpui::Platform>>> =
        const { std::cell::RefCell::new(None) };
}

/// Returns the Android platform, creating it on first use and reusing it
/// afterwards.
///
/// Runs after [`init`] (which [`android_main!`] does) and on the main thread.
pub fn current_platform() -> std::rc::Rc<dyn gpui::Platform> {
    CURRENT.with(|slot| {
        if let Some(platform) = slot.borrow().as_ref() {
            return platform.clone();
        }
        let platform = new_platform().expect("failed to create the Android platform");
        *slot.borrow_mut() = Some(platform.clone());
        platform
    })
}

/// Builds a [`gpui::Application`] on the Android platform.
///
/// This is the Android counterpart of `gpui_platform::application`, so the
/// upstream patch can call `gpui_android::application()` without any other
/// change.
pub fn application() -> gpui::Application {
    gpui::Application::with_platform(current_platform())
}

/// Defines the `android_main` entry point for an application.
///
/// ```ignore
/// gpui_android::android_main!(rscode::main);
/// ```
///
/// The wrapped function must create its GPUI application with
/// [`new_platform`] and run it on the calling thread; this macro only installs
/// the process entry point and the Android runtime (logging, initial
/// `ANativeWindow` acquisition).
#[macro_export]
macro_rules! android_main {
    ($main:path) => {
        /// Native entry point called by `android-activity` on the Rust main
        /// thread once the JVM activity is created.
        ///
        /// `unsafe(no_mangle)` works in every edition; plain `no_mangle` is an
        /// error in edition 2024 crates.
        #[unsafe(no_mangle)]
        pub extern "C" fn android_main(app: $crate::AndroidApp) {
            $crate::init(app);
            $main();
            $crate::shutdown();
        }
    };
}
