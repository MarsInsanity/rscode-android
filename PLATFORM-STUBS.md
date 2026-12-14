# Android platform stubs (0003)

`patches/rscode/0003-android-platform-stubs.patch` adds Android branches to the `app`
crate so the desktop-only modules have a safe answer on Android. It adds no Cargo
dependencies and makes no JNI calls; the Java/JNI platform side stays in
`vendor/gpui_android`.

## Modules

- `webview.rs` + `webview/android.rs`: inert `Native`, `View`, `Retained`,
  `ClipView`, `place()` and `supported()`. `supported()` is always **false**, so
  the workbench never creates a webview and uses its ordinary editors. Webviews
  are unsupported on Android in this patch set. `Retained<T>` is `Rc<T>` and
  every native operation is a no-op. `dispatch_page_keystroke` is already
  defined in `webview.rs` for every non-Linux target, so no re-export is needed.
- `keyboard_layout.rs`: `current_key_event()` returns `None`,
  `current_layout_info()` returns `Value::Null` and `current_raw_mapping()`
  returns `{}`. This selects the shared key-code fallback instead of a native
  keyboard mapper.
- `power.rs` + `power/android.rs`: idle time 0, locked false, thermal state
  `unknown`, battery false, animations/high-contrast/screen-reader false;
  assertions and both watchers are no-ops. Blocker IDs still count.
- `dialog.rs`: no native message box on Android, so `native_box` is false and
  the existing workbench custom-dialog path is used.
- `policy.rs`: empty `WATCHED_PATH`, a no-op `watch_policy_changes`, and no
  native policy values in `read_native_policies` (settings registry only).
- `system_wide_keybindings.rs`: a `HotKeys` that never registers an accelerator
  and never reports a press; system-wide keybindings are unsupported on Android.

## Verification

- `patch -p1 --dry-run` against a fresh LF `git archive` checkout: all 8 files
  clean; a real apply reproduces the edited tree exactly (`diff -r` clean).
- 0001 + 0002 + 0003 apply in order to a scratch checkout.
- The new stub modules type-check in a standalone harness with minimal gpui
  shims (`cargo check` exit 0, only dead-code warnings from the harness).
- Full `cargo check --target aarch64-linux-android -p app` did **not** complete.

## Remaining blockers (outside the files this task may edit)

- `native/crates/exthost`: compile errors for the missing Android branches of
  `CURRENT_TARGET_PLATFORM` (`stores/mod.rs`), `KeychainError`/`accounts`
  (`main_thread_secret_state.rs`) and `resolve_proxy_with`,
  `lookup_kerberos_authorization`, `send` (`request.rs`). 11 errors observed.
- `native/crates/files` depends on `trash 5.4.0`, which has no Android platform
  backend. Scratch-only workaround: allow trash's freedesktop backend on
  Android; a real fix needs a dependency/vendor decision.
- Static inspection (not compile-confirmed, the check stopped at exthost):
  `workbench/themes::host_color_scheme` and
  `workbench/accessibility::{watch_assistive_apps, screen_reader_running}` have
  only macOS/Linux/Windows definitions and need Android fallbacks.
- Toolchain/environment for the check: the pinned 1.100.0 toolchain lacked the
  `aarch64-linux-android` std (added with `rustup target add`), NDK compilers
  need `CC_aarch64_linux_android`/`AR_aarch64_linux_android` set, and there is
  no usable Zig for `libghostty-vt-sys` in WSL. The Windows Zig 0.13.0 on the
  C: drive fails with `error: BadPathName` when the build script runs it; the
  check that reached `exthost` used a scratch-only artifact stub.
