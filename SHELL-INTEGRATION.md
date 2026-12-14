# Android shell integration

`patches/rscode/0002-android-shell.patch` makes RSCode buildable as an
Android shared library. This note records the approach and what is still
blocked; the patch itself is self-contained (comments at each hunk).

## Approach

- **Library form of `app`.** `native/crates/app/Cargo.toml` gains
  `[lib] name = "app"`, `path = "src/lib.rs"`. `src/lib.rs` only does
  `include!("main.rs");` under an explanatory comment, so every `mod`
  declaration and `crate::` path keeps resolving from the same crate root in
  both the binary and library forms.
- **Header caveat (verified with rustc).** A bare `include!` of upstream
  `main.rs` fails with E0753: its leading `//!` doc lines and
  `#![cfg_attr(windows, windows_subsystem = "windows")]` are inner
  items, rejected inside an `include!` expansion. The patch therefore
  converts the `//!` block to `//` comments and moves `windows_subsystem`
  onto the thin desktop `main()` as an outer `cfg_attr`. Lib and bin forms
  of that shape compile (checked with a minimal rustc harness). The
  Windows-only attribute itself is unverified on Windows here (cfg'd out on
  Linux) and should be confirmed by a Windows desktop build.
- **`run()` instead of `main()`.** Upstream `fn main()` becomes
  `pub fn run() -> anyhow::Result<()>`; a thin
  `#[cfg(not(target_os = "android"))] fn main()` at the end of the file calls
  it for the desktop binary target. On Android there is no `main`; the shell
  crate calls `app::run()` directly.
- **Android application construction.** The `gpui_platform::application`
  import and call are cfg'd to non-Android. On Android, `run()` builds
  `gpui::Application::with_platform(gpui_android::new_platform()?)` and
  `bundled` is `None` (no desktop app bundle beside an executable).
- **Shell crate.** New `native/crates/android_shell` (picked up by the
  workspace `crates/*` glob) with `[lib] name = "rscode_android"`,
  `crate-type = ["cdylib"]`, depending on `app` and (on Android)
  `gpui_android` + `android-activity`. Its `src/lib.rs` defines
  `#[no_mangle] pub extern "C" fn android_main(app: android_activity::AndroidApp)`
  which calls `gpui_android::init(app)`, then `app::run()` (logging a
  returned error), then `gpui_android::shutdown()` — mirroring the
  backend's `android_main!` macro with an explicit entry point. On
  non-Android targets the file is cfg'd out (empty cdylib).
- **App root on Android.** `app_root` on Android comes from the
  `RSCODE_APP_ROOT` env var, falling back to `app-root/` under the user
  data dir (itself under the app-private dir, see patch 0001). The Gradle
  asset extraction that populates that tree and sets the variable is not
  implemented here — this patch only defines where the runtime looks.
- **Harness.** `lib/packaging.sh` builds `-p android_shell` (was `-p app`)
  and still expects `librscode_android.so` in `android/jniLibs/arm64-v8a/`
  (the cdylib name now produces it directly; the old libapp.so rename
  fallback is harmless dead code kept deliberately).
  `tests/test_build_harness.py` asserts the new target and output name.

Relative paths used: from `native/crates/app`, `../../vendor/gpui_android`;
from `native/crates/android_shell`, `../../vendor/gpui_android` and
`../app`. The build harness already copies `vendor/*/` into
`native/vendor/` (see `lib/patches.sh`).

## API mismatch found (needs lead decision)

The brief for this task assumed the backend would expose
`gpui_android::application() -> gpui::Application`. The `vendor/gpui_android`
actually present in this repo instead exposes `new_platform() ->
anyhow::Result<Rc<dyn gpui::Platform>>`, `init(app)` / `shutdown()`, an
`android_main!` macro, and re-exports `AndroidApp`. This patch uses that
real API (it is the only one that can compile against the tree on disk).
If the backend is changed to the briefed `application()` API instead, the
swap in `main.rs` is one hunk: replace
`gpui::Application::with_platform(gpui_android::new_platform()?)` with
`gpui_android::application()` (and the shell keeps its `init`/`shutdown`
calls only if the backend still provides them).

## Verification

- Patch generated from LF copies of the upstream files (study clone, CRs
  stripped) with `a/`/`b/` paths; `patch -p1 --dry-run` against a fresh LF
  copy in /tmp succeeds, as does applying 0001 then 0002 in harness order
  and the reverse dry-runs the harness uses for idempotence. Exact commands
  and output were reported with this change.
- `python -m unittest discover -s tests -v` passes (dry-run harness only).
- The `include!` + thin-`main` shape was compiled with rustc (lib and bin
  forms) in a minimal harness, which is how the E0753 header issue above
  was found.

## Still blocked / unverified

- **No Android compile was run.** There is no Android build of the patched
  tree yet: `vendor/gpui_android` was still incomplete when checked (its
  `lib.rs` declares modules not yet present on disk), so nothing here can
  be claimed to compile for `aarch64-linux-android`.
- **Cargo check of the real `app` crate was not run.** The study clone has
  no VS Code `upstream/` checkout, which `app`'s build script requires
  (`native/vscode_src.rs`), and a full check would also need the NDK
  toolchain. Manifest-level checks only (see above).
- **`gpui_platform` on the Android target is unverified.** It remains a
  plain (non-target-specific) dependency of `app` with wayland/x11
  features, merely unused on Android. If it fails to build for Android, it
  needs to move under `cfg(not(target_os = "android"))` — deliberately not
  done here, as that exceeds this patch's stated scope.
- **Modules beyond `main.rs` are untouched.** Any Android compile errors in
  the ~150 `app` submodules (e.g. unix-only `shell_env`) will surface only
  on a real Android build and belong to follow-up patches.
- **Runtime prerequisites are not wired:** the Java host must set
  `RSCODE_APP_ROOT` (and patch 0001's `RSCODE_HOME`/`RSCODE_USER_DATA`),
  and the Gradle asset extraction must populate the app root before first
  launch, or the app starts with an empty/missing `product.json` tree.
