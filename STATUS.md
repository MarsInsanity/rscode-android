# Status

Last updated: 2026-12-14 (lead, Hy4 Flash).

## Verified environment

- Host: Windows, PowerShell. Git, `gh` (logged in as MarsInsanity), JDK 25,
  Python 3.12, Node, WSL Ubuntu 24.04, `adb` all present.
- Android device connected: `112c426c` (OnePlus N200 TMO, Android 12).
- SDK at `C:\Users\Amarey\AppData\Local\Android\Sdk`: platforms android-35,
  build-tools 35.0.0 / 36.0.0, NDK 25.2.9519653 and 27.2.12479018.
- Rust targets installed: `aarch64-linux-android`, `x86_64-pc-windows-msvc`.
  `cargo-ndk` is **not** installed yet.
- No Gradle wrapper in this repo yet; a template exists in the artcraft study
  clone under `templates/gradle/`.

## Work done

- P0 repository foundation: `.gitignore`, `README.md`, `AGENTS.md`,
  `PORT-PLAN.md`, `STATUS.md`. Git repo initialised, remote
  `https://github.com/MarsInsanity/rscode-android.git` set, not committed.
- Shallow study clones of `rokartur/rscode` and `MostafaXS1/artcraft-android`
  live in `C:\Users\Amarey\AppData\Local\Temp\opencode\rscode-study\`.
- P3 Android Gradle project under `android/`: wrapper (Gradle 8.11.1),
  manifest with `GpuiActivity` and `FilePickerActivity`, build files, theme,
  launcher icon, and Java glue (`GpuiActivity`, `GpuiBridge`,
  `FilePickerActivity`) implementing the JNI contract in `android/README.md`.
- `.github/workflows/build.yml` skeleton: toolchain setup, APK artifact upload.
  No release/publish job (the lead must approve that separately).

## Verified

- Java glue compiles against `platforms/android-35/android.jar` with
  `javac -source 17 -target 17` (one warning about `-source` without `--release`).
- Windows free memory at setup: 17.6 GB (above the 6 GB build threshold).
- **Build harness (P1) reviewed by the lead:** `python -m unittest discover -s tests -v`
  → 9 tests OK; `bash -n` on every shell script in WSL → OK;
  `bash build.sh -dry-run` → correct command plan, creates nothing.
- Harness/Gradle path mismatch fixed: Gradle now reads `../jniLibs`.
- `tests/test_android_project.py` added (manifest/library name, jniLibs path,
  Java JNI contract); full suite now 14 tests OK.
- `patches/rscode/0001-android-user-data.patch` created and verified with
  `patch -p1 --dry-run` against a checkout with LF endings (WSL clones are LF;
  the Windows study clone has CRLF because `core.autocrlf=true`).
- Bun 1.4.5 installed in WSL. `cargo-ndk` install still running in background.

## Workers

- Harness worker (free model) finished. Its files were reviewed and the checks
  above were re-run by the lead.
- Both DeepSeek v4.1 Flash spawns were stopped (the first never started; the
  second was stopped when the owner pointed out two were running). Neither
  produced files. No DeepSeek worker of ours is active.
- Workers within the owner's model rules:
  1. free (SubQ, active): `vendor/gpui_android` Rust backend; asked to set
     `RSCODE_HOME`, `RSCODE_USER_DATA`, `RSCODE_APP_ROOT` via `prepareAppRoot()`,
     and to route SAF save through `requestSave`.
  2. free (Muse Ember, finished): `0002-android-shell.patch`, harness target.
  3. one Hy4-Flash worker besides me (active): `0003-android-platform-stubs.patch`.
  4. free (Muse Ember, active): Android JS runtime staging for extensions.
  No DeepSeek worker of ours is active.

## Full-functionality requirements (owner, 2026-12-14)

The owner requires extensions, file open and file save to work — not just a
launching app. Current wiring:
- Open: SAF ACTION_OPEN_DOCUMENT -> staged cache path -> `fileResult`.
- Save: SAF ACTION_CREATE_DOCUMENT -> staged writable path -> `fileResult`.
- App root: `GpuiBridge.prepareAppRoot()` extracts the VS Code tree once.
- Extensions: need a bundled aarch64 Node runtime and the exthost bundle;
  worker 4 is designing the staging. This is the largest remaining blocker.

## Not yet done

## Device milestone (2026-12-14, 12:45)

A debug APK built from this repo now **renders the RSCode workbench** on the
connected Android 12 device (OnePlus N200 TMO, API 31). Screenshot:
`logs/device-20261214-124502.png`. GPUI's wgpu/Vulkan backend draws the menu
bar, Welcome page, editor area and status bar; 216 system fonts load.

Fixes that got there (all in the repo):
- `AMotionEvent_getActionButton` is API 33; replaced with `ButtonState` on Android 12.
- JNI `FindClass` from the native thread used the bootstrap loader; now resolves
  `GpuiBridge` through the Activity's classloader.
- Empty argv on Android panicked `args[1..]`; patch 0010.
- `scan_system_extensions` read a build-machine path; patch 0011.
- First-launch asset extraction blocked startup (ANR) and a bulk unzip aborted;
  startup now extracts only product/package metadata plus `themes.zip`.
- The pending ANativeWindow was never attached to the GPUI window; fixed in
  `vendor/gpui_android/src/platform.rs`.

Icons are fixed by staging codicons; the current screenshot
`logs/device-20261214-125130.png` shows the full workbench with icons.

All first-launch archives now extract on device without aborting: themes,
`extensions.zip`, `exthost.zip`, `node_modules.zip`. The extension host launches
under the bundled Node 24.20.0 after replacing the package's old
`libc++_shared.so` with NDK 27's. Current extension errors:
- `@vscode/spdlog` is a Linux native addon; a JS shim is staged now.
- Built-in extensions have no compiled `out/` JS; `pnpm run compile` failed
  because `build/` deps were missing, being installed now.
- egl warning and downlevel flags are harmless; Vulkan Adreno 619 is selected.

Touch input verified: `adb shell input tap` on "Open File..." launched the
Android SAF picker (`com.google.android.documentsui`), proving the touch →
GPUI command → JNI → SAF path works. Completing a pick and Save As write-back,
plus soft-keyboard entry, still need device checks.

## First Android compile check (2026-12-14)

`tools/try-build.sh` (patches 0001-0003 + vendored backend, then
`cargo ndk -t arm64-v8a -P 35 check -p android_shell`) now compiles several
hundred dependencies and reaches real workspace code. Current failures:
- `trash 5.4.0` has no Android platform backend (used by `files`).
- `libghostty-vt-sys` needs Zig 0.17.1: installed. Its cache failed with
  AccessDenied on the Windows-mounted drive; fixed by setting
  `CARGO_TARGET_DIR` to a WSL-native path in `tools/try-build.sh` and
  `lib/packaging.sh`. Ghostty now compiles.
- `exthost` has undefined Android symbols: `CURRENT_TARGET_PLATFORM`,
  `KeychainError`/`accounts`, `resolve_proxy_with`,
  `lookup_kerberos_authorization`, `send`.
- `app` still lacks Android branches for `themes::host_color_scheme` and
  `accessibility::{watch_assistive_apps, screen_reader_running}`.

Patches: 0001 (user data), 0002 (cdylib shell), 0003 (platform stubs),
0004 (trash/exthost), 0005 (Node exthost runtime), 0006 (app fallbacks),
0007 (gpui_platform cfg). All apply cleanly in order. `patches.sh` uses
per-patch stamps now, because 0007 touches the same file as 0002.
With Zig 0.17.1 and a WSL-native Cargo target dir, `files`, `exthost` and
`vendor/gpui_android` compile for Android. The remaining 40 errors are in
the `app` crate's OS-specific branches; patch 0008 is being written.

Runtime staging: `fetch-node-android.sh` verified the SHA256 of
nodejs-mobile 24.20.0-0 and compiled `libnode_bin.so` with the Linux NDK.
`bun port/tools/build-exthost` produced `out-exthost/bootstrap-exthost.js`.
Installing upstream `pnpm` dependencies needs a Linux Node in WSL; that is
installing now.

The whole Rust workspace now compiles and links for Android (`TRY_BUILD_OK`,
then a full `cargo ndk build` produced `librscode_android.so`). The link blocker
was `-lsqlite3`, fixed by patch 0009 enabling `rusqlite/bundled` on Android.
`tools/stage-runtime.sh` now retries asset removal on the DrvFs mount and
staged all 473 MB of exthost/VS Code assets successfully.
`android/gradlew` was converted to LF, and a JDK with `javac` (21) was
installed in WSL; `lib/toolchain.sh` now exports JAVA_HOME for Gradle.
The first Gradle APK assembly is running.

Save As now writes back to the SAF document: Java polls the staged file and
copies changes to the document URI (GpuiBridge.registerSaveTarget).

No APK has been built; nothing committed or pushed. `bun` 1.4.5,
`cargo-ndk` 4.1.2, Zig 0.17.1, Node 24.20.0 and Linux NDK 27.2 are in WSL.
Upstream RSCode (`bcb3900`) and VS Code 1.150.0 trees are prefetched,
`node_modules` installed, and the exthost bundle built.
