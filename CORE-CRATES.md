# Core crates on Android (0004)

`patches/rscode/0004-android-core-crates.patch` gives the `files` and `exthost`
crates Android branches so they compile for `aarch64-linux-android`. It adds no
Cargo dependency, vendors no crate, and leaves every desktop path unchanged.

## Choices

- **`files` / trash.** `trash 5.4.0` has no Android platform backend
  (`platform::PlatformTrashContext`, `delete_all_canonicalized`). Android has no
  desktop trash - the MediaStore bin is not reachable through a file API - so
  `disk.rs` compiles its trash branch only off Android, deletes permanently
  there, and `enable_trash()` answers false. `trash` moved from `[dependencies]`
  to `[target.'cfg(not(target_os = "android"))'.dependencies]` in
  `files/Cargo.toml`, so it is not built for Android at all. A vendored shim
  crate was rejected: it would add a dependency (and a pretend trash) for a
  feature Android does not have; cfg-gating is smaller and honest.
- **`exthost` / `stores/mod.rs`.** `CURRENT_TARGET_PLATFORM` is `android-arm64`
  (or `android-x64`), a name of its own: the Marketplace has no Android target,
  so only `universal`/`undefined` extensions match (no Linux native build is
  installed on Android), and the update feed has no file for it.
- **`exthost` / `main_thread_secret_state.rs`.** `KeychainError` is
  `std::io::Error` on Android, `keychain()` returns an `Unsupported` error (the
  caller already falls back to `in_memory()` secrets, as upstream does when
  safeStorage has no encryption), and `accounts()` reads the in-memory map.
- **`exthost` / `request.rs` + `request/android.rs`.** No HTTP client is linked
  and Android ships no curl binary, so `send` returns a clear error;
  `resolve_proxy_with` answers `DIRECT` (no system proxy is read here) and
  `lookup_kerberos_authorization` reports no GSS-API binding, as Linux does.

## Verification

- `patch -p1 --dry-run` on a fresh LF `git archive` checkout of `bcb3900` with
  0001-0003 applied: all 6 files clean (`DRY_RUN_OK`).
- `cargo ndk -t arm64-v8a -P 35 check -p exthost` (which builds `files` too):
  `Finished` in 24.09 s, no errors or warnings.
- `tools/try-build.sh` applied 0004 cleanly (`patching file` for all 6 files) and
  then failed later, outside this patch's crates, on `gpui_platform` (below).

## Remaining blockers (other patch groups)

- `gpui_platform` (GPUI backend group): the `cfg_select!` in
  `gpui-fast/crates/gpui_platform/src/gpui_platform.rs` has no Android predicate,
  `error: none of the predicates in this cfg_select evaluated to true`. It stops
  `-p android_shell` before `app` is checked.
- Earlier run only: `libghostty-vt-sys`'s Zig build failed with an `AccessDenied`
  rename inside its cache on `/mnt/d`; the latest run built it, so it looks
  transient (concurrent builds sharing the cache).
