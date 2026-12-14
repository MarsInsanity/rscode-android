# RSCode Android

Unofficial Android port of [RSCode](https://github.com/rokartur/rscode) — VS Code
rebuilt in Rust on GPUI — built with the same build-time-patching tactic as
[artcraft-android](https://github.com/MostafaXS1/artcraft-android).

This is an independent port. It is not affiliated with or endorsed by
Artur Rok, Microsoft, or the RSCode project.

## The tactic

We do **not** maintain a fork of RSCode. Every build:

1. clones the upstream RSCode tree into `source/rscode/` (reused across builds),
2. applies our patches from `patches/rscode/` and copies our vendored crates
   (`vendor/`) into the checkout,
3. adds an Android platform backend for GPUI and the Android runtime glue,
4. cross-compiles the Rust binary for `aarch64-linux-android`,
5. assembles and signs an APK from `android/`.

Upstream changes therefore flow in by bumping one tag; we never rebase a fork.
`source/`, `build/` and `output/` are gitignored.

## Requirements

- Rust with the `aarch64-linux-android` target, `cargo-ndk`
- Android SDK (platform 35+, build-tools, NDK 25+) and a JDK
- Bun, Node.js 24, pnpm 12 and Zig 0.17 (for the upstream extension host)
- Python 3

## Status

See `PORT-PLAN.md` for the phases and `STATUS.md` for verified results.
The port is **in progress** — see the status file before assuming a phase works.

## Build

```sh
bash build-debug.sh          # debug APK for a connected device
bash build.sh                # release APK (locally signed, testing only)
```

APKs land in `output/`. Install and watch logs:

```sh
adb install -r output/rscode-*.apk
adb logcat -s rscode
```

Release builds for distribution run in GitHub Actions; see `.github/workflows/`.
