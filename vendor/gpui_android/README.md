# gpui_android

Android platform backend for GPUI, used by the RSCode Android port. It
implements `gpui::Platform` and `gpui::PlatformWindow` on top of
[`android-activity`] 0.6 (NativeActivity) and `gpui_wgpu` (wgpu on the
`ANativeWindow`, Vulkan with a GL/GLES fallback), pinned to the same
`gpui-fast` revision RSCode vendors
(`f0a91cf952678e4d205da1ec189b6d134e975bcd`).

The build harness copies this directory into `native/vendor/` and links it into
the application's `cdylib`. Only `src/` is compiled from here: the Java host
lives in `android/app/src/main/java/com/rscode/android/` in the port repository,
because it is shared with the Gradle project.

## Public API

```rust
pub use android_activity::AndroidApp;

pub fn init(app: AndroidApp);                  // logging, JNI, data paths, first window
pub fn shutdown();
pub fn new_platform() -> anyhow::Result<Rc<dyn gpui::Platform>>;
pub fn current_platform() -> Rc<dyn gpui::Platform>;  // cached per thread
pub fn application() -> gpui::Application;            // for the patched app main

gpui_android::android_main!(my_app::main);     // defines `android_main`
```

The patched application `main` should build its app with
`gpui_android::application()` (or `Application::with_platform(new_platform()?)`.
`android_main!` only installs the process entry point; `init` runs before the
application and `shutdown` after it returns.

## Modules

| Module | Role |
|--------|------|
| `lib.rs` | Crate API, `application()`/`current_platform()`, `android_main!` |
| `platform.rs` | `AndroidPlatform`: `Platform` impl, lifecycle, looper event loop |
| `window.rs` | `AndroidWindow`: `PlatformWindow` impl, wgpu surface lifetime, input/IME dispatch |
| `dispatcher.rs` | Main-thread queue, background workers, timer thread |
| `queue.rs` | Priority queue used by the dispatcher (GPUI's own is not compiled on Android) |
| `runtime.rs` | `AndroidApp` handle, JNI singleton, JVM→main event queue, SAF ids, insets, data paths |
| `jni_bridge.rs` | Every JNI call, both directions, against `com.rscode.android.GpuiBridge` |
| `input.rs` | NDK `KeyEvent`/`MotionEvent`/`TextEvent` → `PlatformInput` |
| `keyboard.rs` | Android key codes/meta state → GPUI `Keystroke`/`Modifiers` |
| `text_system.rs` | `gpui_wgpu::CosmicTextSystem` loaded with `/system/fonts` |
| `display.rs` | Single `PlatformDisplay` backed by the activity configuration |

## Threading and frames

* `android_main`'s thread is GPUI's main thread. It blocks in
  `AndroidApp::poll_events` when idle and drains the main queue between events.
* Background tasks run on a worker pool; `dispatch_after` runs on a timer
  thread. Both post back through the dispatcher, which wakes the looper with
  `AndroidAppWaker`.
* Java calls the `native` methods of `GpuiBridge` on the JVM UI thread. They only
  push onto the runtime's mutex-protected queue and wake the looper;
  `platform.rs` drains it on the main thread.
* GPUI frame requests coalesce through the NDK `AChoreographer` (one vsync
  callback at a time, posted on the main thread). The callback marks a frame
  due and wakes the looper; without a choreographer the backend falls back to
  an immediate looper wake. Frames are only requested while the window is
  visible, resumed and has a configured surface.

## Rendering and lifecycle

`MainEvent::InitWindow` builds a `WgpuRenderer` on the `ANativeWindow`;
`MainEvent::TerminateWindow` calls `unconfigure_surface`, keeping the device,
pipelines and glyph atlas alive. The next `InitWindow` calls `replace_surface`,
so rotation and backgrounding do not re-initialise the GPU or re-upload fonts.
`WgpuRenderer::recover` handles device loss.

Lifecycle follows GPUI's documented Android mapping: `onStart`→`Foreground`,
`onResume`→`Active`, `onPause`→`Inactive`, `onStop`→`Background`. The surface is
only released on `TerminateWindow`, not on `Stop`.

## Input

Touches come from the NDK input queue (`InputAvailable`): stable Android pointer
ids become `TouchId`s, multi-touch moves are delivered per pointer, and
`Cancel` maps to `TouchPhase::Cancelled`. Mouse/trackpad/stylus sources map to
GPUI mouse and scroll events. Hardware keys are resolved through
`KeyCharacterMap` (layout-aware, including dead keys), so Ctrl/Alt/Shift/Super
reach `Modifiers` and `Keystroke` correctly.

IME text comes from the Java `InputConnection` through `imeCommit`,
`imeComposition`, `imeDelete` and `imeAction`, applied to GPUI's
`PlatformInputHandler`. The Java `keyEvent` native is also handled; the Java
`motionEvent` native is accepted but ignored because the NDK queue is
authoritative (documented in `runtime.rs`).

## Java contract

Implemented against `android/app/src/main/java/com/rscode/android/GpuiBridge.java`
(not vendored here).

Java → Rust: `imeCommit(String)`, `imeComposition(String,int,int)`,
`imeDelete(int,int)`, `imeAction(int)`, `keyEvent(int,int,int,int)`,
`motionEvent(int,int,float,float,float,int,long)`, `fileResult(int,String[])`,
`clipboardChanged(String)`.

Rust → Java: `requestFile(int,boolean,boolean)`, `requestSave(int,String)`,
`showIme(int)`, `hideIme()`, `setClipboard(String)`, `openUrl(String)`,
`filesDir()`, `cacheDir()`, `nativeLibraryDir()`, `prepareAppRoot()`.

The clipboard is *read* through the activity's `ClipboardManager` directly
(`GpuiBridge` has no getter); `clipboardChanged` maintains a fallback cache.
Insets are derived from `AndroidApp::content_rect` and the surface size, so no
Java call is needed and IME changes are reflected.

## Startup paths

`init(app)` installs logcat logging, attaches JNI, then sets, in this order:

* `RSCODE_HOME` and `RSCODE_USER_DATA` from `GpuiBridge.filesDir()`;
* `RSCODE_APP_ROOT` from `GpuiBridge.prepareAppRoot()` (or `<filesDir>/app-root`);
* `RSCODE_CACHE_DIR` and `TMPDIR` from `GpuiBridge.cacheDir()` (the extension
  host's socket path must be short and writable);
* `RSCODE_NODE_BIN` as `<nativeLibraryDir>/libnode_bin.so`, from
  `GpuiBridge.nativeLibraryDir()`.

Exact list: `RSCODE_HOME`, `RSCODE_USER_DATA`, `RSCODE_APP_ROOT`,
`RSCODE_CACHE_DIR`, `TMPDIR`, `RSCODE_NODE_BIN`. They must exist before the
patched app main reads settings or spawns the extension host.

## Verification

No claim below is made without the command that produced it.

* `cargo check --manifest-path vendor/gpui_android/Cargo.toml --target
  aarch64-linux-android` with NDK 27.2 (`aarch64-linux-android26-clang` as
  CC/CXX/linker, `llvm-ar` as AR): **passes**, exit code 0, 7 warnings (unused
  helpers kept for hosts that post frame/inset events).
* `cargo fmt --manifest-path vendor/gpui_android/Cargo.toml -- --check`:
  **clean**.
* `wsl -e bash tools/try-build.sh` (the real harness: applies the upstream
  patches, vendors this crate into the checkout, runs `cargo ndk -t arm64-v8a
  -P 35 check -p android_shell`): this crate **compiles** (7 warnings) and the
  `app` crate compiles; the build stops in `android_shell`, outside this crate,
  because `crates/android_shell/src/lib.rs:14` uses `#[no_mangle]` in an
  edition-2024 crate (needs `#[unsafe(no_mangle)]`).
* Not verified: linking the final `.so` into an APK, or running on a device.

## Stubs, TODOs and known deviations

* `PlatformWindow::prompt` returns `None`: Android dialogs are activity-owned and
  `GpuiBridge` has no `AlertDialog` hook yet.
* System notifications are logged, not posted.
* Credential storage returns an error: Android Keystore is not wired.
* `text_scale_factor` is 1.0 (`Configuration.fontScale` is Java-only) and
  `power_mode`/`thermal_state` stay at their defaults.
* `reveal_path` is a no-op and `path_for_auxiliary_executable` is an error;
  `nativeLibraryDir()` is exposed for the app layer to implement exec support.
* Mouse double-click count is always 1 (`MotionEvent` click count is JVM-only);
  GPUI's touch recognizers still handle double taps.
* The scroll sign (`-h, -v` for Android axes) is unverified on hardware.
* IME composing offsets are advisory: GPUI marks the inserted run rather than
  mapping the offsets into the document. `finishComposingText` has no Java
  caller in the current host, though the handler path exists.
* `prompt_for_paths` prefers documents when both files and directories are
  allowed, because Android's picker cannot mix them. `requestSave` returns the
  staged cache path; copying back to the document URI is the Java host's job.
* Image clipboard entries are not supported.
* Accessibility (`a11y_*`) is not implemented.
* `TextEvent` (GameActivity full-state IME) is only partially mapped; the
  NativeActivity host uses the Java `InputConnection` path.

## Provenance and licence

Apache-2.0, like GPUI. The backend adapts patterns from GPUI's own backends at
the same revision (`gpui_ios`, `gpui_linux`), `ejpir/pig`'s `gpui_android`
(MIT/Apache dual-licensed reference), `itsbalamurali/gpui-mobile` and
`Dylanmurzello/zed-android-port`. No GPL-only code was used. The Java host under
`android/` is part of the port repository, not this crate.
