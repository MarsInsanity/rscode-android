# Build harness

`build.sh` / `build-debug.sh` are thin wrappers over `lib/build-common.sh`
(release/debug). They fetch upstream at build time, apply our patches, copy
vendored crates in, cross-compile the Rust cdylib, and package an APK.
Upstream is never forked; `source/`, `build/` and `output/` are gitignored.

## Usage

```sh
bash build.sh [options]          # release
bash build-debug.sh [options]    # debug
```

| Option | Meaning |
| --- | --- |
| `-stable` (default) | Latest stable upstream release tag (`gh` releases/latest, else `git ls-remote` filtered to plain semver tags). |
| `-tag=<tag>` | Specific upstream tag, e.g. `-tag=v1.150.0.1`. |
| `-main` | Upstream `main` branch. |
| `-appname=<name>` | Display name (default `RSCode`, or `$RSCODE_APPNAME`). Exported to Gradle as `RSCODE_APPNAME`. |
| `-packagename=<pkg>` | Android package (default `com.rscode.android`, or `$RSCODE_PACKAGENAME`). Exported as `RSCODE_PACKAGENAME`. |
| `-skip-exthost` | Skip `bun port/tools/build-exthost` (Bun then not required). |
| `-dry-run` | Print every command and resolved value; execute/create nothing; exit 0 even if tools are missing (they become warnings). |
| `-h` | Help. |

Invalid refs (empty, `..`, leading `-`, whitespace), package names without a
dot, empty app names and unknown arguments fail before anything runs.

## Pipeline (`lib/`)

1. `toolchain.sh` — requires `git`, `python3`, `cargo`, `rustup`, `java`,
   `adb` (PATH or `$ANDROID_HOME/platform-tools/adb[.exe]`), and an Android
   SDK with `platforms/android-35` plus an NDK. Sets `TARGET=
   aarch64-linux-android`, API 35, NDK `27.2.12479018` (override with
   `RSCODE_TARGET_SDK` / `RSCODE_NDK_VERSION`), ABI `arm64-v8a`.
   Bootstraps `cargo-ndk` (`cargo install cargo-ndk --locked`) and the Rust
   target on real runs only. SDK search order: `ANDROID_HOME`,
   `ANDROID_SDK_ROOT`, `~/Android/Sdk`, `/opt/android-sdk`,
   `$ROOT/android-sdk`, then a Windows SDK under WSL
   (`/mnt/c/Users/*/AppData/Local/Android/Sdk`). `~/.cargo/bin` is added to
   PATH when present (non-interactive WSL shells often lack it).
2. `source.sh` — clones `https://github.com/rokartur/rscode.git` with
   `--depth 1 --branch <ref>` into `source/rscode`, or reuses the existing
   checkout. A dirty checkout is reused unchanged (never reset); a clean one
   may be moved with `fetch` + `checkout`. The actual ref is written to
   `build/<mode>/source-ref.txt`.
3. `patches.sh` — applies each `patches/rscode/*.patch` with
   `patch -p1 -d source/rscode` (already-applied patches are detected with a
   reverse dry-run and skipped; a patch that applies neither way fails).
   Copies each `vendor/*/` into `source/rscode/native/vendor/` with rsync.
   With no patches/vendors yet it logs that and continues.
4. `packaging.sh` — unless `-skip-exthost`, runs
   `(cd source/rscode && bun port/tools/build-exthost)`; builds the cdylib
   from `source/rscode/native` with
   `cargo ndk -t arm64-v8a -o android/jniLibs build [--release] -p app`
   (output: `android/jniLibs/arm64-v8a/librscode_android.so`; a lone
   `libapp.so` is renamed); then runs
   `bash android/gradlew -p android assembleRelease|assembleDebug` and
   copies the APK to `output/rscode-<mode>.apk`.
   Signing: `RSCODE_KEYSTORE` (+ `RSCODE_KEYSTORE_PASSWORD`,
   `RSCODE_KEY_ALIAS`) when set, otherwise the Gradle debug key from
   `android/app/build.gradle`.

## Dry run and tests

`-dry-run` executes no clone/patch/cargo/gradle command and creates no
`source/`, `build/` or `output/`; missing tools/SDK become warnings and the
would-be bootstrap commands are printed. Tests rely on this:

```sh
python -m unittest discover -s tests -v
```

(`tests/test_build_harness.py` copies the harness to a temp workspace;
needs `bash` on PATH — on Windows, the WSL launcher.)

## Known limits (unverified)

- `android/app/build.gradle` currently points `jniLibs.srcDirs` at
  `../../jniLibs` (repo-root `jniLibs/`), while this harness writes to
  `android/jniLibs/` per the port spec. One of the two must be aligned by
  whoever owns `android/` before a real APK picks up the `.so`.
- `RSCODE_APPNAME` / `RSCODE_PACKAGENAME` are exported for Gradle but the
  current `android/` project does not consume them, so `-appname=` /
  `-packagename=` alone do not yet change the built APK's identity.
- The APK glob copied to `output/` assumes AGP's default
  `android/app/build/outputs/apk/<variant>/` layout.
- `-stable` resolution uses the network on real runs (by design); dry-run
  prints the `gh`/`git ls-remote` commands and a `<latest-stable-tag>`
  placeholder instead of running them.
