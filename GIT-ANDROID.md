# Git on Android

RSCode's git extension activates on Android but reports "Git installation
not found", because there is no `git` binary on the device. This note
records the chosen aarch64 git source, how it is staged at build time,
and how the Rust/Java side must discover it. Nothing here has run on a
device yet.

## Chosen source

**baulk/git-minimal, release `v2.56.1`, musl-static aarch64 tarball**
(Git 2.56.1, statically linked against musl libc):

- URL: `https://github.com/baulk/git-minimal/releases/download/v2.56.1/git-minimal-musl-v2.56.1-linux-aarch64.tar.xz`
- SHA256: `f62332d84b40c15e3d572dff87fe91d9ddead7da3b81d3123a7abe424e4e0a4e`
- The tarball ships a single static `bin/git` (and `bin/curl`,
  `bin/git-shell`, `scalar`) plus `libexec/git-core/` (the subcommand
  helpers, mostly symlinks back to `git`), templates and a CA bundle.
  `file` reports `ELF 64-bit LSB executable, ARM aarch64, statically
  linked`; `readelf` shows no `PT_INTERP` and no dynamic section, so
  the Android linker is not involved and no shared libraries need
  staging.

### Why this source

- A static musl binary runs on any aarch64 Android device regardless of
  Android version or Bionic: no glibc, no Termux prefix, no library
  renames.
- The pin is a GitHub release asset, immutable, with a published
  SHA256, so the build is reproducible.
- Git itself is GPLv2; shipping it in an APK is fine, but the APK must
  carry the GPL-2.0 licence text and offer the corresponding source.
  `baulk/git-minimal` is MIT-licensed build tooling on top of upstream
  Git; curl is MIT/X (curl). The CA bundle is Mozilla's (MPL-2.0).
  Licence notices are release work for the lead, listed under
  "Unverified".

### Alternatives considered

| Source | Verdict |
|---|---|
| Termux `git` .deb | Real Bionic build, but links against the Termux prefix (`/data/data/com.termux/files/usr/lib`) and versioned libs (`libssl.so.4`, ...). Would need patchelf rpath surgery and library renames. Kept as documented fallback only. |
| EXALAB/git-static | Static, but Git 2.20.1 is too old and the project is unmaintained. |
| Building git from source with the NDK | Most control, days of work; not justified while a pinned static build exists. |

If the pinned tarball ever becomes unavailable, fall back to the Termux
path described in `docs/EXTENSION-HOST.md` (extract the debs,
`patchelf --set-rpath '$ORIGIN'`, rename versioned libraries) or drop a
prebuilt binary into `.cache/git-android/manual/` and run
`bash tools/stage-git-android.sh --manual`.

## Build-time flow

```sh
bash tools/stage-git-android.sh            # fetch (if needed) + stage
bash tools/stage-git-android.sh --dry-run  # print the plan, touch nothing
bash tools/stage-git-android.sh --manual   # use .cache/git-android/manual/
bash tools/stage-git-android.sh --skip-git # no-op
```

`tools/stage-runtime.sh` calls `tools/stage-git-android.sh` after staging
Node, respecting `--dry-run`. `build.sh`/`build-debug.sh` reach it through
`lib/packaging.sh` (`stage_android_runtime`), skipped with `-skip-exthost`.

State layout:

| Path | Purpose |
|---|---|
| `.cache/git-android/<version>/` | Extracted tree (`bin/git`, `libexec/git-core`, `share/...`) |
| `.cache/git-android/downloads/` | Cached tarball |
| `.cache/git-android/manual/` | Manual drop-in |
| `android/jniLibs/arm64-v8a/libgit.so` | Executable git binary |
| `android/app/src/main/assets/git.zip` | Helper tree, extracted on first launch |

## Discovery on the device

The git extension calls `findGit`, which on Linux tries each hint and
then `findSpecificGit('git', ...)`, i.e. it spawns `git` from `PATH`.
Two ways to make that resolve on Android:

1. **PATH for the exthost.** When launching the extension host, add the
   directory containing `libgit.so` to `PATH`. Because the file is named
   `libgit.so`, also provide a `git` entry: the Java host can create a
   symlink `git -> libgit.so` in a writable directory that is on `PATH`,
   or the Rust host can spawn git by absolute path. The cleanest is to
   set `RSCODE_GIT_BIN` and let the host resolve it.
2. **`RSCODE_GIT_BIN`.** Set this env var to the absolute path of
   `libgit.so` (`<nativeLibraryDir>/libgit.so`). A small host-side change
   can read it and pass that path as the hint to `findGit` (or set
   `git.path` in the extension's configuration). Until that wiring
   exists, the binary is staged but unused.

Helper paths the binary needs at runtime (set these in the child env when
invoking git, or rely on the defaults below):

- `GIT_EXEC_PATH` -> extracted `libexec/git-core` (default compiled in is
  `/usr/local/libexec/git-core`, which does not exist on the device).
- `GIT_TEMPLATE_DIR` -> extracted `share/git-core/templates`.
- `GIT_SSL_CAINFO` -> extracted `share/git-minimal/curl-ca-bundle.crt`
  (needed for HTTPS clone/push).
- `HOME` -> the app's files dir (already set by the host).

## Unverified

- No APK has been built with `libgit.so`; the binary has never executed
  on Android. First device run must check exec permission from
  `nativeLibraryDir`, symlink resolution for the `git` name, and that the
  static ELF is accepted by the Android seccomp sandbox.
- `git.zip` extraction into the app root and the `GIT_EXEC_PATH` wiring
  are not implemented in Java yet.
- `RSCODE_GIT_BIN` consumption is not implemented in Rust/Java yet.
- HTTP transport needs `git-remote-https` from `libexec/git-core`; those
  helpers are symlinks to `git` and must resolve to the staged binary on
  the device.
- Licence notices (GPL-2.0 for Git, MIT/X for curl, MPL-2.0 for the CA
  bundle) are not yet bundled in the APK.
- `bash -n` and `--dry-run` were checked; no real download was performed
  during this change beyond the research fetch used to inspect the
  tarball.
