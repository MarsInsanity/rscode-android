# Extension host runtime on Android (patch 0005)

`patches/rscode/0005-android-exthost-runtime.patch` makes the extension host
start as a child process running the bundled aarch64 Node launcher
(`libnode_bin.so`, see `docs/EXTENSION-HOST.md`). It touches two upstream
files, both under `#[cfg(target_os = "android")]` so desktop behaviour is
unchanged. No new dependencies, no commit.

## Exact changes

1. **`native/crates/app/src/main.rs`, `run()` — runtime selection.** On
   Android the runtime is forced to `Runtime::Node` (`#[cfg(target_os =
   "android")]`); the `--node` argument check stays for every other target.
   The app process never receives `--node`, and no Bun binary exists on
   device.
2. **`native/crates/app/src/main.rs`, `run()` — Android environment.** Right
   after `app_root` is computed and before `product::load`, before any
   launch/GPUI/exthost thread exists, one cfg-gated block settles the
   environment the host child inherits, then `set_current_dir` moves the
   process (and therefore the child, which inherits cwd) to the same
   directory; a cfg-gated rebinding of `working_dir` follows `VSCODE_CWD`:

   | Variable | Value |
   |---|---|
   | `TMPDIR` | preset `TMPDIR`, else preset `RSCODE_CACHE_DIR`, else `<files>/cache` (created) |
   | `HOME` | preset `HOME`, else `RSCODE_HOME`, else the files directory |
   | `VSCODE_CWD` | preset value, else `app_root`; also the process cwd |
   | `NODE_PATH` | `<app_root>/node_modules:<app_root>/out-exthost/node_modules` |
   | `RSCODE_APP_ROOT` | the computed `app_root` (re-asserted) |

   "Files directory" derives from `RSCODE_HOME`, else `user_data`'s parent.
   Existing values from native init (`gpui_android::init` already sets
   `RSCODE_HOME`/`RSCODE_USER_DATA`/`RSCODE_APP_ROOT`) are honoured, not
   clobbered. The writes use one `unsafe { std::env::set_var(..) }` block
   under a `// SAFETY:` comment: in Rust 2024 `set_var` is unsafe because a
   concurrent reader could observe a torn environment, and this is
   `run()`'s single-threaded startup — no launch listener, GPUI or session
   thread has been spawned yet, and all later threads are created after the
   writes. `apply_shell_env` runs later and only writes variables on a
   successful shell resolution, which cannot happen on Android (no shell),
   so these values stand.
3. **`native/crates/exthost/src/lib.rs`, `Runtime::executable()`.** On
   Android, for `Runtime::Node`, the function returns `RSCODE_NODE_BIN`
   verbatim when set and non-empty, else the bare name `libnode_bin.so` (so
   a spawn failure names the missing launcher). It never consults
   `current_exe()` (the system's `app_process64`) for Node on Android. Bun
   and all non-Android paths are byte-identical to upstream.

Checked and deliberately unchanged:

- **Command construction.** `ExtensionHost::start` for `Runtime::Node`
  already builds exactly `executable <entry> --skipWorkspaceStorageLock`
  (empty `runtime_args`, empty `extra_args` unless a debug port is set),
  and `extension_host_start::exthost_entry` already resolves
  `<app_root>/out-exthost/bootstrap-exthost.js`. Only the executable
  resolution and the inherited environment/cwd changed. Note the entry
  fallback (a build-machine checkout path) does not exist on device, so the
  extracted tree must actually contain `out-exthost/bootstrap-exthost.js`.
- **Sockets.** `exthost/src/pipe.rs` is Windows-only (`#[cfg(windows)]` in
  `lib.rs`) and never compiles on Android. The single-instance socket
  (`launch::socket_path`) is already under `user_data`. The host socket in
  `ExtensionHost::start` is `std::env::temp_dir()/vscode-gpui-exthost-<pid>-<n>.sock`;
  with `TMPDIR` set above it lands under the derived cache directory
  (roughly 80 characters for the real app paths, under the 108-char
  `sun_path` limit) instead of the nonexistent `/tmp`. No absolute `/tmp`
  remains on the start path outside tests. No `ELECTRON_RUN_AS_NODE`, no
  `LD_LIBRARY_PATH` (the launcher's `$ORIGIN` RUNPATH covers `libnode.so`).

## Verification (all run, host-side only)

Patch is LF, `a/`/`b/` paths, SHA256
`ba7d60fdbfa7290a2971469d933224ff195098e3273e75b501fc3ff052f87638`.

Fresh-checkout dry-run, in WSL, from a clean clone of the upstream HEAD
(`bcb39000037f9629efe8f71bfb2a55f78e32d435`) with patches 0001–0003 applied
in order (0004 did not exist at verification time):

```sh
git clone --no-hardlinks source/rscode /tmp/rscode-0005-fresh2
patch -p1 -i patches/rscode/0001-android-user-data.patch    # + 0002, 0003 likewise
patch -p1 --dry-run -i patches/rscode/0005-android-exthost-runtime.patch
```

Result: `checking file native/crates/app/src/main.rs` and
`checking file native/crates/exthost/src/lib.rs`, exit 0. Applying it in
the fresh tree produces files byte-identical to the edits the patch was
generated from, and the reverse dry-run (the harness already-applied check)
passes. A sibling patch `0006-android-app-fallbacks.patch` appeared from
another session mid-task; stacking 0005 then 0006 in a fresh tree was also
dry-run- and apply-clean.

Compile, exact command `wsl -e bash
/mnt/d/Documents/OpenCode/rscode-android/tools/try-build.sh`: **exit 1, and
the patched crates were not reached.** The Android check fails first in
dependencies: `trash 5.4.0` has no Android platform module
(`E0433`/`E0599` in trash's own `lib.rs`), and `libghostty-vt-sys`'s zig
build failed renaming results in its cache (`AccessDenied`, with a
concurrent session's build sharing that cache). A narrower
`cargo ndk -t arm64-v8a -P 35 check -p exthost` fails identically in
`trash` before `exthost` itself. So the new code is **not
compiler-verified**; as a weaker check, both patched files parse cleanly
under `rustfmt --edition 2024` (formatting diffs only, no parse errors).
Nothing has run on a device.

## Remaining blockers for full extension functionality

1. **`RSCODE_NODE_BIN` is passed by nobody today.** Verified in-tree:
   `GpuiBridge.java` exposes only `filesDir()`/`prepareAppRoot()` (no
   `nativeLibraryDir()`), and `gpui_android::configure_paths` sets only
   `RSCODE_HOME`/`RSCODE_USER_DATA`/`RSCODE_APP_ROOT`. Until the bridge
   gains a native-library-dir method and native init sets `RSCODE_NODE_BIN`
   to `<nativeLibraryDir>/libnode_bin.so`, `executable()` returns the bare
   launcher name and the spawn fails with ENOENT. The same wiring can pass
   the real `cacheDir` as `TMPDIR`/`RSCODE_CACHE_DIR`; without it the
   derived `<files>/cache` is used (functional, not the system cache dir).
2. **Dependency-level Android failures block every crate check** (`trash`,
   `libghostty-vt-sys` above — presumably patch 0004's territory). Until
   those compile, this patch's Rust is unverified by cargo.
3. **Asset extraction and APK staging** (lead): `prepareAppRoot()` must
   populate `app_root/{out-exthost,node_modules,extensions,product.json}`
   before first host start, the harness must run
   `fetch-node-android.sh` + `stage-runtime.sh` before packaging, the three
   Node libraries must land uncompressed and executable in the APK's
   `jniLibs`, and Node/libc++ licence notices must ship in the APK.
4. **Bun-only workers stay Bun**: `encoding_guess::start_worker` (its
   script uses `Bun.stdin`) and `workbench::language_detection::start_worker`
   still spawn `Runtime::Bun.executable()`. On Android both fail gracefully
   (no encoding guess; language detection disables itself) but neither works.
5. **Known limits** (from `docs/EXTENSION-HOST.md`): desktop-built native
   `.node` addons will not load under Android's libc/ABI, and extensions
   that spawn `node` or a shell by `PATH` name will fail — only the host
   itself is launched by absolute path.
6. **On-device verification still owed**: exec of `libnode_bin.so` from
   `nativeLibraryDir`, `$ORIGIN` lookup of `libnode.so`, and the first
   `bootstrap-exthost.js` handshake against `VSCODE_EXTHOST_IPC_HOOK` with
   Node 24.20.0. None of this has run yet; do not claim extensions work.
