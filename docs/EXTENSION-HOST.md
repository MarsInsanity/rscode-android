# Extension host on Android: the Node.js runtime

RSCode runs its extension host as a child process. On desktop that is
Bun, or Node when `--node` is passed (`Runtime::Node` in
`native/crates/exthost/src/lib.rs`: the executable named `node` beside
the app binary, else on `PATH`; no extra arguments). Android has
neither Bun nor Node, so the port ships its own Node.js.

This document records the chosen runtime, where it comes from, how it
is fetched and staged at build time, and exactly what the Rust and
Java sides still need so the host actually launches. It does not
claim an APK works: nothing here has run on a device yet.

## Chosen source

**digidem/nodejs-mobile, release `v24.20.0-0`, full Android zip**
(Node.js 24.20.0 underneath):

- URL: `https://github.com/digidem/nodejs-mobile/releases/download/v24.20.0-0/nodejs-mobile-android-24.20.0-0.zip`
- SHA256: `f5ffbaf4f2679fa9180b0758c637c2f8fc8828300f95129badf213a028fb37bb`
  (the digest GitHub publishes for that release asset; the download
  was taken and re-hashed while writing this note, and it matched)
- The zip ships `bin/arm64-v8a/libnode.so` (~87 MB, 16 KB LOAD
  alignment) and Node's headers under `include/node/`. The "lite"
  variant of the release is **not** used: it drops ICU, the
  inspector, `node:sqlite` and type stripping, and extensions use
  `Intl`.

`libnode.so` is a library, not an executable. `tools/fetch-node-android.sh`
therefore compiles a five-line launcher against it with the NDK
clang++ and ships the result as `libnode_bin.so`:

```cpp
#include <node/node.h>
int main(int argc, char* argv[]) { return node::Start(argc, argv); }
```

compiled with `-std=c++20 -fPIE -pie -Wl,-rpath,$ORIGIN
-Wl,-z,max-page-size=16384 -lnode`. `node::Start` runs the normal
Node main loop on the calling thread, so from RSCode's point of view
the extension host is still an ordinary child process — the same
shape as desktop's `node out-exthost/bootstrap-exthost.js`. That
matters: process isolation, restart and crash handling in
`extension_host_start.rs` all assume a separate process.

Verified for the pinned `libnode.so` (readelf, 2026-12-14):

- AArch64, `SONAME libnode.so`, Android note API level 24 (the app's
  `minSdk` is 26, so this is fine).
- `DT_NEEDED`: `libm.so`, `libdl.so`, `liblog.so`,
  `libc++_shared.so`, `libc.so` — all system libraries except
  `libc++_shared.so`, which the fetch script copies from the NDK
  sysroot. No other dependencies to stage.
- Exports `_ZN4node5StartEiPPc` (`node::Start(int, char**)`).
- LOAD segments are 0x4000-aligned (16 KB pages).

The launcher was also linked once with the Windows-host NDK 27.2
clang++ (`aarch64-linux-android26-clang++.cmd`) against the pinned
`libnode.so` in a scratch directory: it links, is a PIE with
interpreter `/system/bin/linker64`, `RUNPATH $ORIGIN`, and with
`-Wl,-z,max-page-size=16384` its LOAD alignment is 0x4000. That
binary was **not** run (no device), and it was not committed.

Trust note, plainly: digidem/nodejs-mobile is a fork of the original
nodejs-mobile project, maintained as a public build "recipe"
(small patches applied to a pinned upstream Node tree, built by
GitHub Actions; the release was built from recipe commit
`7c55423d73`). It is not the official Node.js project. The pin plus
SHA256 check is what makes the download reproducible; the manual
drop-in path below lets the owner substitute a self-built
`libnode.so` without changing any other script.

### Licence

Node.js is MIT-licensed (see the `LICENSE` file in any Node.js tree;
the Termux package's `copyright` file carries the same text).
nodejs-mobile's mobile patches and tooling are offered under the
same MIT terms per that repository's README. `libc++_shared.so`
from the NDK is Apache-2.0 with the LLVM exception. Shipping these
in an APK means the APK should carry the corresponding notices —
that is release work for the lead, listed under "Still to wire up".

## Alternatives considered

| Source | Verdict |
|---|---|
| nodejs.org `linux-arm64` tarball | Official, but built for glibc Linux, not Android's Bionic. It will not run on Android. |
| Official nodejs-mobile (staltz), latest `v18.20.4` | Real and reputable, but Node 18 is too old: the exthost bundle and VS Code 1.150 code use post-18 APIs (e.g. `require()` of ESM, which RSCode's own `lib.rs` notes needs Node 22.10+ behaviour). Also a library, so it would need the same launcher. |
| Termux `nodejs-lts` .deb (24.24.0-1, aarch64) | A real standalone Bionic `node` executable — no launcher needed. Rejected as primary, kept as fallback (see below). |
| NDK cross-build of Node from source | Most control, most work: Node's Android build needs the mobile patch set anyway (that is what nodejs-mobile is), plus days of build fixing. Not realistic here. |
| Bun for Android | No official Android build exists. RSCode's default runtime stays unavailable on device; `--node` is the path. |

Why not Termux, in detail (checked 2026-12-14 against
`nodejs-lts_24.24.0-1_aarch64.deb`, SHA256
`b7c171b8f490714933be33d522877fd933c49383e75646bb362019b2154a8678`
from Termux's `Packages` index):

- Its `DT_RUNPATH` is the absolute Termux prefix
  (`/data/data/com.termux/files/usr/lib`). On our device that path
  does not exist, so every library would have to be found another
  way: `patchelf` to rewrite RUNPATH to `$ORIGIN` (the tool is not
  part of the documented toolchain), or relying on
  `LD_LIBRARY_PATH`, which the Android linker does not honour the
  way a desktop one does for app processes.
- It dynamically links eight Termux packages (`libz.so.1`,
  `libcares.so`, `libsqlite3.so`, `libcrypto.so.4`, `libssl.so.4`,
  `libicui18n.so.79`, `libicuuc.so.79`, `libc++_shared.so`, plus
  transitive ones such as `libicudata`). The versioned file names
  (`libz.so.1`, `libssl.so.4`, …) are a packaging risk in
  `jniLibs`: Android/AGP handling is built around `lib*.so` names,
  so several files would need `patchelf --replace-needed` surgery
  as well.
- Termux's apt pool only carries the current version. A pinned
  `.deb` 404s after the next LTS bump, so the pin rots on a
  schedule we do not control. (The GitHub release asset above is
  immutable and stays put.)
- Hard-coded Termux prefix strings throughout the binary
  (`node_prefix`, temp dir, shell paths). Mostly harmless for
  running one script file, but it is Termux's prefix, not ours.

If the digidem build ever becomes unavailable, Termux is the manual
fallback: extract the debs, `patchelf --set-rpath '$ORIGIN'` on the
binary and libraries, rename the versioned libraries and their
`DT_NEEDED` entries to `lib*.so` forms, and place the result where
the manual drop-in expects a launcher (`libnode_bin.so`) plus its
libraries beside it. That swap needs its own device testing.

## Build-time flow

Run in WSL (Linux) before Gradle packaging:

```sh
bash tools/prepare-upstream.sh    # pnpm deps + built-in extensions
bash tools/fetch-node-android.sh  # download + verify + build launcher
bash tools/stage-runtime.sh       # copy into jniLibs/ and assets/
bash build.sh                    # build.sh runs all three itself
```

`build.sh` / `build-debug.sh` run `tools/prepare-upstream.sh` as step 4
(`lib/upstream.sh`), before the exthost bundle, `tools/fetch-node-android.sh`
and `tools/stage-runtime.sh` (from `lib/packaging.sh`). `-skip-exthost` skips
all of them.

### Preparing the VS Code checkout (pnpm + built-in extensions)

The upstream VS Code checkout is a pnpm workspace. Two installs are needed
before anything reads it:

1. In `source/rscode/upstream`, `pnpm install --ignore-scripts
   --config.node-linker=hoisted --config.symlink=false`. Hoisted, real
   directories because the exthost's `node_modules` is a symlink to this
   tree and `stage-runtime.sh` zips it: a pnpm symlink farm would dangle
   after extraction on the device. `--ignore-scripts` because the Android
   host only needs the packages' JS, not their native builds.
2. In `source/rscode/upstream/build`, plain `pnpm install`: gulp and its
   plugins are a separate workspace with their own lockfile.

Then the built-in extensions are compiled one gulp task at a time
(`pnpm run gulp compile-extension:<name>`). The core list, mirrored in
`tools/prepare-upstream.sh`, is what the app needs to open files, source
control, debug, notebooks and language features:

| Area | Extensions |
|---|---|
| SCM | `git`, `git-base`, `github`, `github-authentication` |
| Editing | `configuration-editing`, `extension-editing`, `emmet`, `merge-conflict`, `references-view`, `search-result`, `terminal-suggest` |
| Debug | `debug-auto-launch` |
| Notebooks | `ipynb`, `notebook-renderers` |
| Language features | `css-`, `html-`, `json-language-features` (client and server each), `markdown-language-features` |
| Package managers | `npm` |

Compilation is best-effort per extension: a failed task (typically GitHub
rate limiting while a postinstall fetches from GitHub) is logged and the
loop continues. The script still fails at the end if any core output is
missing, so a partial tree is never silently staged. `GITHUB_TOKEN` in the
environment raises GitHub's rate limit. `--force` recompiles, `--skip-deps`
/ `--skip-extensions` narrow the run, `--compile-client` additionally runs
`pnpm run compile-client` (best-effort; the Android app bundles the exthost
from `src/` with Bun and does not use upstream's `out/`), and `--dry-run`
prints everything without changing anything.

Idempotent: `pnpm install` is skipped when both `node_modules` trees exist
and the lockfile hashes match `build/upstream/deps.stamp`; an extension is
skipped when its compiled `out/` already has files.

`tools/fetch-node-android.sh`:

1. Downloads the pinned zip to `.cache/node-android/downloads/`
   (skipped if the cached file already matches the pinned SHA256).
2. Verifies SHA256 against the pin. Mismatch is fatal; the file is
   not used.
3. Extracts **only** `bin/arm64-v8a/libnode.so` and `include/node/`
   into a temp dir (Python `zipfile`; absolute or `..` entry names
   are rejected). Nothing from the zip is executed or evaluated.
4. Compiles the launcher (source above) into
   `.cache/node-android/24.20.0-0/libnode_bin.so`, and copies
   `libc++_shared.so` from the pinned NDK's sysroot
   (`RSCODE_NDK_VERSION`, default `27.2.12479018`).
5. Leaves `.cache/node-android/24.20.0-0/` containing `libnode.so`,
   `libnode_bin.so`, `libc++_shared.so`, `include/`, `src/` (the
   generated launcher source) and `SHA256SUMS.txt`.

Compiler lookup: `RSCODE_NODE_CXX` first, then
`aarch64-linux-android${RSCODE_NODE_API}-clang++` under
`$ANDROID_NDK_HOME`, `$ANDROID_HOME/ndk/*`, `$ANDROID_SDK_ROOT/ndk/*`,
`~/Android/Sdk/ndk/*`, `/opt/android-sdk/ndk/*`. Candidates under
`/mnt/` are skipped (a Windows-host NDK there cannot open the
`/mnt/...` source paths), and the candidate must actually run
(`--version` probe), so WSL builds need a Linux-host NDK
(`prebuilt/linux-x86_64`). If none is found, fetch fails with
instructions; a launcher built elsewhere
(e.g. with the Windows NDK clang++.cmd, as was done to verify this
design) can be dropped into the manual dir instead.

Manual drop-in (no download, or no Linux clang++):

```text
.cache/node-android/manual/
  libnode.so          (required, aarch64)
  libnode_bin.so      (prebuilt launcher, optional if include/ present)
  libc++_shared.so    (optional if an NDK sysroot is locatable)
  include/node/node.h (optional, only to compile the launcher)
```

then `bash tools/fetch-node-android.sh --manual`.

Options: `--force` (re-download/rebuild), `--no-launcher`
(download and extract only), `--dry-run` (print URL, SHA256 and
paths; create nothing), `-h`. Environment: `RSCODE_NODE_CACHE`,
`RSCODE_NODE_VERSION` (`24.20.0-0`), `RSCODE_NODE_API` (`26`),
`RSCODE_NODE_ZIP_URL`, `RSCODE_NODE_ZIP_SHA256`, `RSCODE_NODE_CXX`,
plus the usual `ANDROID_*` variables.

To bump the version: take the new release's zip URL and the SHA256
digest GitHub publishes for the asset, update the three constants
at the top of `fetch-node-android.sh`, this file, and
`tests/test_node_runtime.py`, then re-run the checks below.

`tools/stage-runtime.sh` copies, idempotently (the paths it owns
are cleared and recopied; it never touches `librscode_android.so`):

| From | To |
|---|---|
| `.cache/node-android/24.20.0-0/libnode.so` | `android/jniLibs/arm64-v8a/libnode.so` |
| `.cache/node-android/24.20.0-0/libnode_bin.so` | `android/jniLibs/arm64-v8a/libnode_bin.so` |
| `.cache/node-android/24.20.0-0/libc++_shared.so` | `android/jniLibs/arm64-v8a/libc++_shared.so` |
| `<exthost>/` minus its `node_modules` symlink | `android/app/src/main/assets/exthost.zip` (expanded on device) |
| `<exthost>/node_modules` (symlink dereferenced), with the Java shims at their entry points | `android/app/src/main/assets/node_modules.zip` |
| `<vscode>/extensions/` | `android/app/src/main/assets/extensions.zip` |
| `<vscode>/extensions/theme-*` | `android/app/src/main/assets/themes.zip` |
| `<vscode>/node_modules/@vscode/codicons` | `android/app/src/main/assets/codicons.zip` |
| `<vscode>/product.json`, `package.json` | `android/app/src/main/assets/` |

`<exthost>` is `$RSCODE_EXTHOST_DIR`, else repo-root `out-exthost/`
if it has `bootstrap-exthost.js`, else `source/rscode/out-exthost/`
(where `bun port/tools/build-exthost` writes it in the checkout).
`<vscode>` is `$RSCODE_VSCODE_SRC_DIR` (default
`source/rscode/upstream`).

Why `node_modules` only once, beside `out-exthost/`: Node's module
lookup walks parent directories from `out-exthost/`, and VS Code's
`nodeModulesPath` looks beside the `out/` folder — both land on
`app-root/node_modules/`. Copying it twice would double the largest
tree in the APK. The exthost's own `node_modules` is a symlink to
the VS Code tree's; `stage-runtime.sh` follows it once while zipping
`node_modules.zip` and excludes it from `exthost.zip` (`zip -x`),
so the APK never contains a symlink.

`node_modules.zip` also carries the Java host's shims at their
final paths (`@vscode/spdlog/index.js`, `node-pty/lib/index.js`, …,
the list mirrors `GpuiBridge.extractAppAssets`): extraction installs
a usable tree in one pass instead of overwriting entry points only
after the whole unzip.

Options: `--skip-node`, `--skip-assets`, `--dry-run`, `-h`.
Environment: `RSCODE_NODE_CACHE`, `RSCODE_NODE_VERSION`,
`RSCODE_NODE_SRC_DIR`, `RSCODE_JNI_LIBS_DIR`, `RSCODE_ASSETS_DIR`,
`RSCODE_EXTHOST_DIR`, `RSCODE_VSCODE_SRC_DIR`,
`RSCODE_STAGE_NODE_MODULES=0` (skip `node_modules`; the exthost
then cannot resolve its packages — for size experiments only).

Note on `libc++_shared.so`: cargo-ndk may also place a copy in
`jniLibs`. The stage script warns when an existing copy differs and
overwrites it with the one the launcher was linked against (same
NDK normally makes them identical). `fetch-node-android.sh` takes its
copy from NDK `RSCODE_NDK_VERSION` (default `27.2.12479018`; an
explicit `ANDROID_NDK_HOME` wins so the library matches the clang++
that linked the launcher) and checks the chosen file exports the C++
stream symbols. It no longer keeps whatever copy is already cached:
a stale `libc++_shared.so` from an older NDK is replaced, and the
source is recorded in `.cache/node-android/<version>/libc++_shared.source`
(stage-runtime warns if that names a different NDK). A stale 6.7 MB
NDK 25 copy, for example, lacks `std::basic_ostringstream` definitions
and breaks the extension host at load time; NDK 27's is ~1.8 MB.

## Runtime flow (device)

Paths on the device, for package `com.rscode.android`:

- `nativeLibraryDir` = `/data/app/<pkg>-<random>/lib/arm64/` —
  holds `librscode_android.so`, `libnode_bin.so`, `libnode.so`,
  `libc++_shared.so`. Android extracts `jniLibs` there executable
  (the Gradle project already sets
  `packagingOptions.jniLibs.useLegacyPackaging = false`, i.e.
  uncompressed). This is the only place an app may exec from:
  `files/` is under Android 10+ W^X and exec there is refused for
  apps targeting SDK 29+.
- `filesDir` = `/data/data/<pkg>/files/`; the extracted app tree
  (`RSCODE_APP_ROOT`) is `filesDir/app-root/`, matching the
  fallback in patch 0002 (`user_data/app-root`).
- `cacheDir` = `/data/data/<pkg>/cache/` — temp dir.

First launch (Java host, **not yet implemented** — see below):
extract `assets/{product.json,package.json}` → `app-root/`,
`assets/extensions/` → `app-root/extensions/`,
`assets/out-exthost/` → `app-root/out-exthost/`,
`assets/node_modules/` → `app-root/node_modules/`, guarded by a
version stamp so later launches skip it. Only then load the Rust
library.

Launch of the extension host (after the Rust patch below):

```text
<main>  = $RSCODE_NODE_BIN                       # …/lib/arm64/libnode_bin.so
<entry> = $RSCODE_APP_ROOT/out-exthost/bootstrap-exthost.js
argv:   libnode_bin.so <entry> --skipWorkspaceStorageLock
```

That is exactly what `ExtensionHost::start` builds for
`Runtime::Node` today (no runtime args for Node), with the
executable redirected. `ELECTRON_RUN_AS_NODE=1` is **not** needed
and should not be set: it is an Electron convention (an Electron
binary doubling as Node); `libnode_bin.so` is plain Node via
`node::Start`, and Node ignores the variable anyway.

Environment the child must see:

| Variable | Value | Set by |
|---|---|---|
| `RSCODE_NODE_BIN` | `<nativeLibraryDir>/libnode_bin.so` | Rust host (new; see below) |
| `RSCODE_APP_ROOT` | `<filesDir>/app-root` | Rust host (patch 0002 already reads it) |
| `VSCODE_CWD` | workspace folder, else `<filesDir>` | Rust host |
| `NODE_PATH` | `<app-root>/node_modules:<app-root>/out-exthost/node_modules` (colon-separated) | Rust host, in the child env |
| `TMPDIR` | `<cacheDir>` | Rust host — see socket note |
| `HOME` | `<filesDir>` | Rust host |
| `VSCODE_EXTHOST_IPC_HOOK` | unix socket path under `TMPDIR` | already set by `ExtensionHost::start` |
| `VSCODE_HANDLES_UNCAUGHT_ERRORS=true`, `DO_NOT_TRACK=1` | as desktop | already set by `ExtensionHost::start` |

Two gotchas:

- **Socket path.** `ExtensionHost::start` binds
  `std::env::temp_dir()/vscode-gpui-exthost-<pid>-<n>.sock`. Rust's
  `temp_dir()` uses `TMPDIR`, else `/tmp` — which does not exist as
  a writable dir in an app sandbox. Without `TMPDIR` set before the
  first host start, the bind fails. The full cacheDir-based path is
  ~65 characters, under the 108-char `sun_path` limit.
- **Working directory.** An Android app process starts with cwd
  `/`. The child should run with `current_dir(<app-root>)` (or the
  workspace), and `VSCODE_CWD` set to the same, matching desktop's
  `process.ts cwd()` behaviour.

No `LD_LIBRARY_PATH` is needed or wanted: the launcher's `RUNPATH`
is `$ORIGIN`, so the linker finds `libnode.so` and
`libc++_shared.so` beside `libnode_bin.so` in `nativeLibraryDir`.

## Still to wire up (lead)

Build-time staging alone does not launch anything. Remaining work,
in order:

1. **Harness hookup.** Done: `lib/upstream.sh` prepares the VS Code
   checkout (pnpm deps + core extensions) as step 4, and
   `lib/packaging.sh` runs `bash tools/fetch-node-android.sh &&
   bash tools/stage-runtime.sh` after `build_exthost` /
   `build_native_library`, before `package_apk` (all skipped with
   `-skip-exthost`). `-dry-run` prints each nested command.
2. **`.gitignore`.** Done: `jniLibs` outputs are ignored via `*.so`,
   and the staged assets (`out-exthost/`, `node_modules/`,
   `extensions/`, `product.json`, `package.json`, `*.zip`) are
   ignored explicitly (`.cache/` already was).
3. **Rust: pick Node on Android.** In `main.rs` (`run()`), the
   runtime comes from `--node` in `std::env::args()` — which never
   contains it in an app process. On Android, force
   `Runtime::Node`.
4. **Rust: executable path.** In `exthost/src/lib.rs`,
   `Runtime::executable()` looks beside `current_exe()` — on
   Android that is `app_process64` in `/system/bin`, useless. Add
   an Android branch: if `RSCODE_NODE_BIN` is set, use it.
5. **Rust/host: env and dirs.** Before the first window/host
   start, set `RSCODE_APP_ROOT`, `RSCODE_NODE_BIN`, `TMPDIR`,
   `HOME`, `VSCODE_CWD` in the app process (Java has no public
   setenv; do it in native init — `android_shell`'s `android_main`
   or early in `run()` — where `AndroidApp`'s internal data/cache
   dirs are available, and `nativeLibraryDir` comes from Java via
   JNI or from `/proc/self/maps`… the JNI route is the clean one:
   `GpuiBridge` already carries `filesDir()`). Pass `NODE_PATH`
   and `TMPDIR` to the exthost child via `HostOptions.extra_env`,
   and `Command.current_dir(app_root)` in `ExtensionHost::start`.
6. **Java: asset extraction.** In `GpuiActivity` (before
   `System.loadLibrary` / `android_main`): extract
   `assets/{product.json,package.json,extensions/,out-exthost/,node_modules/}`
   to `filesDir/app-root/` when the stamp file
   (`app-root/.assets-version`, holding the APK versionCode) does
   not match. This tree is large (extensions + node_modules);
   expect a slow first launch and several hundred MB — check sizes
   in the APK listing before promising anything.
7. **Gradle check.** Confirm `libnode_bin.so` survives packaging:
   it must be extracted uncompressed and executable in
   `nativeLibraryDir`, and not stripped of its `main`
   (stripping symbols is fine; it is not a library to dlopen).
   `useLegacyPackaging = false` is already set. Restrict
   `abiFilters` to `arm64-v8a` if other ABIs ever appear.
8. **Licence notices** in the APK (Node MIT, libc++ Apache-2.0),
   per the licence note above.
9. **On-device verification** (see below) before calling any of
   this working.

Known limits even once wired: desktop-built native `.node` addons
in extensions will not load (wrong libc/ABI); extensions that
spawn shells or `node` by name from `PATH` will fail — only the
exthost itself is launched by absolute path.

## Verification

Done while writing this (host-side only):

- Downloaded the pinned zip; its SHA256 matches both the pin in
  `fetch-node-android.sh` and the digest published on the GitHub
  release asset.
- `readelf` on the pinned `libnode.so`: dependencies, SONAME,
  API-24 note, 16 KB alignment, `node::Start` export (listed
  above).
- Linked the launcher against the pinned `libnode.so` with NDK
  27.2 clang++ in a scratch dir: PIE, interpreter
  `/system/bin/linker64`, `RUNPATH $ORIGIN`, `DT_NEEDED libnode.so`
  + `libc++_shared.so`, 16 KB LOAD alignment with the
  `max-page-size` flag. Not committed, not run.
- `bash -n` on both scripts in WSL; `python -m unittest discover
  -s tests -v` green, including `tests/test_node_runtime.py`
  (argument parsing, dry-runs, manual drop-in, staging into a temp
  tree — no network, no real `android/` tree touched).
- Harness update (2026-12-14): `bash -n` on `build.sh`,
  `build-debug.sh`, `lib/*.sh` and `tools/*.sh`; `python3 -m unittest
  discover -s tests -v` green (34 tests, including the stale-libc++
  refresh, the shim zip and the Java/stage shim-list comparison);
  `bash build.sh -dry-run` and `bash build-debug.sh -dry-run` exit 0
  and print `bash tools/prepare-upstream.sh` as step 4;
  `prepare-upstream.sh --skip-deps` finds all 22 core compile outputs
  in the local checkout.
- `libc++_shared.so`: the stale 6.7 MB cached copy was deleted and
  regenerated by `fetch-node-android.sh`; the new file is 1,794,776
  bytes and byte-identical (SHA256 `f9992c4b…`) to NDK
  27.2.12479018's sysroot copy, with 6 `basic_ostringstream`
  definitions under `nm -D`. `stage-runtime.sh --skip-assets` staged
  it without a version warning.
- `GpuiBridge.java`'s shim list and `NODE_MODULE_SHIMS` in
  `stage-runtime.sh` are compared by a test (8 entries).

Not verified — do not claim otherwise:

- No APK has been built with the staged files, and the launcher
  has never executed on Android. First device run must check:
  exec from `nativeLibraryDir` (`libnode_bin.so --version`), the
  `$ORIGIN` lookup of `libnode.so`, and `libc++_shared.so` symbol
  coverage.
- No exthost handshake (`bootstrap-exthost.js` against
  `VSCODE_EXTHOST_IPC_HOOK`) has happened on device; Node 24.20.0
  from this build may still diverge from Bun/Node-desktop
  behaviour the bundle was tested with.
- The regenerated `libc++_shared.so`, the recompiled built-in
  extensions and the shim-baked `node_modules.zip` from this
  harness change have not been exercised on a device; earlier
  device runs are recorded in `STATUS.md`.
