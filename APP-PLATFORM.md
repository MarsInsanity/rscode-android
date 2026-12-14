# Android `app`-crate platform branches (patch 0008)

`patches/rscode/0008-android-app-platform.patch` fixes the 40 `app` compile errors left after patches 0001-0007. It touches 15 files under `native/crates/app/src/` and changes no dependency: `pasteboard` is a module inside `clipboard.rs`, not a crate, and the `gpui_platform` target section from 0007 is untouched (no `Cargo.toml` change).

## Reused Linux behaviour (Android has the same kernel interfaces)

- `diagnostics.rs`: `machine()` is the Linux implementation (`/proc/cpuinfo`, `/proc/meminfo`, cpufreq, `proc_field`/`proc_kilobytes`), plus the `AF_PACKET` MAC arm in `network_interfaces()`. Bionic libc has no `getloadavg`, so load average comes from `/proc/loadavg` in a new Android branch.
- `terminal/pty.rs`: `foreground_process()` (`tcgetpgrp` + `/proc/<pgid>/cmdline`), `cwd()` (`/proc/<pid>/cwd`) and `has_child_processes()` (`/proc/<pid>/task/<pid>/children`) are the Linux bodies.
- `workbench/process_explorer.rs`: `total_memory` via `sysconf(_SC_PHYS_PAGES) * _SC_PAGESIZE`, as on Linux.
- `nls.rs`: `os_locale()` is the Linux environment chain (`LC_ALL`/`LC_MESSAGES`/`LANG`); Android sets none of these today, so it falls back to `en-US` until the backend supplies the system locale.
- `settings_import.rs`: support dir is `~/.config` as on Linux; no desktop editor folder exists on device, so the source filter finds nothing.
- `product.rs`: `BUNDLED_APP` is `resources/app` (the Linux suffix); `main.rs` still sets `bundled` to `None` on Android, so this only marks a staged `RSCODE_APP_ROOT` tree with that layout as bundled.
- `workbench.rs`: `is_tahoe_or_newer()` returns `false`, as on Linux/Windows.
- `app_icon.rs`: `image()` returns `None` (the APK launcher icon shows), `logo()` returns the same `port/AppIcon.png` as Linux/Windows, and `set()` is a no-op.

## New inert Android branches (stubbed)

- `clipboard.rs`: new `pasteboard` module - `write_data`/`add_data` write nothing, `read_data` returns `None`, `has()` is `false`, find text is empty. GPUI's clipboard-format methods only exist on Linux/Windows and the Android backend carries plain text only; text copy/paste still goes through `cx.write_to_clipboard`.
- `update/install.rs`: `running_bundle()` returns `None`, so the update service stays disabled (`NotBuilt`); Android updates come through the APK.
- `workbench/host.rs`: `is_always_on_top()` is `false` and `set_always_on_top()` does nothing (one activity window, no floating level in the backend).
- `metered_connection.rs`: `watch()` sends `false` (unmetered) once; there is no NetworkCapabilities query in this crate.
- `accessibility_signals.rs`: `SoundPlayer::play()` is a silent no-op pending a backend audio player. The `HashMap` import is now macOS/Linux-only (it was unused on Android).
- `workbench/shell_command.rs`: `shell_script()` is `bin/code` under the app root, which does not exist on device, so installing the shell command reports it cannot find the script.
- `workbench/quick_input_view.rs`: `system_reduces_transparency()` returns `false` (the existing Linux/Windows shortcut).

Desktop behaviour is unchanged: every hunk is either a new `target_os = "android"` branch or adds `android` to an existing `any(...)` cfg whose body already returns the same inert/procfs result there.

## Verification

- Fresh checkout (read-only upstream clone): patches 0001-0007 applied, then `patch -p1 --dry-run` for 0008 reported all 15 files cleanly, and a real apply also succeeded with no offsets/fuzz.
- Build: `wsl -e bash tools/try-build.sh` (cargo-ndk check of `android_shell`, which checks `app`). The `app` crate now compiles for `aarch64-linux-android` (22 warnings, no errors; log captured as `compile-app-0008.log` with the patchwork artifacts). The run then stops on one remaining error outside this patch's files: `crates/android_shell/src/lib.rs:14` uses `#[no_mangle]`, which Rust 2024 requires as `#[unsafe(no_mangle)]`. That file belongs to patch 0002, so the fix goes there (one line), not in 0008.

## Remaining blockers and unverified items

- Not run on a device: `/proc` field availability/permissions (cpuinfo model name, cpufreq, `cwd` links), `sysconf` physical pages, `tcgetpgrp` foreground lookup and `AF_PACKET` entries in `getifaddrs` are compile-verified only.
- Functional stubs to fill in later, in the backend where they belong: custom clipboard formats (file list, HTML) and find pasteboard, signal sounds, metered-connection detection, system locale, reduced transparency, always-on-top, shell-command link, in-place updates.
- Warnings remain but do not fail the check: 22 in `app` (unused `high_contrast`/`screen_reader` re-exports in `power.rs`, unreachable code and unused `working_dir` in `main.rs`, webview dead code from the 0003 stubs, and the now-unused `media` field on `SoundPlayer`) plus `gpui_android` dead code.
- Blocking `try-build.sh`/`TRY_BUILD_OK` until fixed by the 0002 owner: `#[no_mangle]` -> `#[unsafe(no_mangle)]` in `native/crates/android_shell/src/lib.rs` (patch 0002).
- No desktop build was run; desktop code paths are cfg-identical except for the widened `any(...)` cfgs noted above.
