# Status

Last updated: 2026-12-14.

## Environment (verified)

- Windows host with PowerShell; WSL Ubuntu 24.04; JDK 21 with `javac`; Python
  3.12; Node 24.20.0; Bun 1.4.5; Zig 0.17.1; cargo-ndk 4.1.2; Linux NDK 27.2.
- Android 12 (API 31) device connected over adb. The build hosts a Linux SDK/NDK
  inside WSL; the device is reached through the host's adb.
- The Rust workspace compiles and links for `aarch64-linux-android`; full debug
  APK builds and installs.

## Verified on device

- The RSCode workbench renders: menu bar, Welcome page, activity bar with
  codicons, editor area, status bar. Vulkan on Adreno 619 is selected; 216
  system font files load. Screenshots are under `logs/`.
- Touch input works: tapping "Open File..." launches the Android SAF document
  picker.
- The extension host launches under bundled Node 24.20.0, completes its IPC
  handshake, and activates emmet, git-base, git and github. Desktop-only native
  addons are replaced with JS shims under `android/app/src/main/assets/shims/`.
- SAF open works: a document picked from Downloads opened in the editor with
  its contents. Typing through the Android soft keyboard inserted text, and
  File > Save wrote the edit back to the document URI on device storage.
- A hardware mouse click opened the File menu, so mouse input reaches GPUI.
- A pinned static aarch64 git is staged and used: the git extension activates
  on device without "Git installation not found" and the staged executable is
  launched. The terminal shim now spawns a real shell under host Node; it has
  not been exercised on device because app shortcuts cannot be injected with
  adb without Android intercepting them.
- All 34 Python tests pass; a clean rebuild from patches to APK succeeds.

## Known gaps

- First launch extracts about 1.1 GB of staged archives and can take minutes;
  the extension host can start before extraction finishes. Only themes and
  codicons are synchronous.
- The Android app hosts one window per activity: File > New Window is refused
  rather than breaking the visible window.
- Android 15+ forces edge-to-edge; the theme opts out until the workbench pads
  for window insets itself.
- Built-in extensions were compiled in CI; the workflow installs dependencies
  and compiles them inside the harness.
- SAF opened files now register for write-back, but the write-back is a polling
  copy on a background thread, not a completion handshake. Folder picking is
  unsupported.
- Native-side HTTP and system locale are stubbed on Android (assumed by a new
  patch being written).
- The Android WebView host starts, page-to-native messages and virtual-host
  resource serving are wired through JNI (both exports verified in the built
  library). Webview content itself has not been visually verified on device.
  Range requests are not forwarded. Desktop clipboard formats are inert.
  Terminals spawn a shell via the shim but are unverified on device.
- Secrets are stored in memory, not in the Android keystore.
- No release has been built or published. Five commits are on the fork's main.

## Commits

- `e8039c6` — build harness, vendored GPUI Android platform, Gradle/Java host,
  and the first 11 upstream patches. Local changes after that are uncommitted
  pending review.
