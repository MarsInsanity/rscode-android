# Port plan

## Why this shape

RSCode is a Rust/GPUI app. GPUI has desktop platform backends but no Android
one at the pinned version. Android support therefore has three layers:

1. **Platform backend** — a `gpui_android` crate implementing `gpui::Platform`
   and `PlatformWindow`, with the wgpu renderer, touch/IME/mouse input,
   lifecycle and Android paths. Vendored and copied into the checkout by the build.
2. **Runtime glue** — Java classes for the Activity, IME `InputConnection`,
   SAF file picker, clipboard and system fonts, plus a Gradle project that
   packages the Rust `.so`.
3. **Patching** — small patches to the upstream checkout: select the Android
   backend, swap OS-specific modules (webview, file dialog, keybindings,
   settings storage) for Android equivalents, make the extension host optional
   until a JS runtime is bundled.

Reference implementations we can adapt, all using the same GPUI `Platform`
trait and wgpu renderer:
- `longbridge/gpui-mobile` — `gpui-pre` 0.3.x, Android/iOS (Apache option).
- `ejpir/pig` — `crates/gpui_android`, Zed GPUI, on-screen keyboard and SAF.
- `Dylanmurzello/zed-android-port` — large Zed port, GameActivity-based.

None matches rscode's pinned `gpui-fast` exactly, so each is a reference,
not a drop-in. The pinned API is what `native/vendor/gpui-fast/crates/gpui` in
the upstream checkout defines.

## Phases

- [ ] **P0 — Repo foundation.** Git, docs, agent rules. *(done, uncommitted)*
- [ ] **P1 — Build harness.** Fetch/patch/build/package scripts; dry-run tests.
- [ ] **P2 — Android GPUI backend.** Vendored crate, compiles for the Android target.
- [ ] **P3 — Android runtime glue.** Activity, IME, touch, SAF, clipboard, fonts.
- [ ] **P4 — App patches.** Paths, keybindings, webview, optional extension host.
- [ ] **P5 — Device validation.** Install on the connected phone/tablet, fix crashes.
- [ ] **P6 — CI and release.** GitHub Actions build, APK artifact, then release.

## Hard blockers, ranked

1. **Extension host.** Upstream runs VS Code's extension host on Bun or Node.
   Neither ships for Android. The core editor works without it; extensions,
   language servers and search need a bundled JS runtime. A Termux-style
   aarch64 `node` binary in `assets/` is the intended route. Treat the app as
   core-editor-first until this is solved.
2. **GPUI backend.** No Android backend at the pinned GPUI revision. Adapt one
   of the references above to the pinned `Platform` trait.
3. **Webviews.** Upstream uses WKWebView/WebKitGTK/WebView2. Android WebView
   needs a `Native` implementation in `app/src/webview/`.
4. **Storage paths.** `~/.rscode` does not exist on Android. Redirect to the
   app's files directory before `main` touches it.
5. **Physical keyboard layout / modifiers.** GPUI's keyboard mapper comes from
   the platform backend; Android key events need mapping to GPUI `Keystroke`
   with Ctrl/Alt/Shift and IME composition.
6. **The app is a binary, not a library.** `native/crates/app` only declares a
   `[[bin]]` named `rscode`. Android needs a `cdylib` exporting `android_main`.
   Plan: add a `lib` target to `app` (all the `mod` declarations move to
   `src/lib.rs`, `main.rs` becomes a thin desktop wrapper), then add a small
   `android_shell` cdylib crate that depends on `app` and `gpui_android` and
   calls `app::run()` from `android_main`. The harness must build
   `-p android_shell`, not `-p app`.

## Harness/app alignment (lead note)

- `android/app/build.gradle` uses `jniLibs.srcDirs = ['../jniLibs']`, matching
  the harness output `android/jniLibs/arm64-v8a/`. This was fixed after the
  harness worker flagged the mismatch.
- `-appname` and `-packagename` are exported to Gradle as `RSCODE_APPNAME` /
  `RSCODE_PACKAGENAME` but the Gradle project does not consume them yet.

## Rules for verification

- Never claim a phase works without a command and its result in `STATUS.md`.
- Run builds in WSL (`wsl -e bash ...`), with `ANDROID_HOME` exported.
- Before a build, check Windows has at least 6 GB free.
- Test every APK on the connected device (`adb devices`), with logcat captured.
- Do not publish a release until the lead says the app is ready.
