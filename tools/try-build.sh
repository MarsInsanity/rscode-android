#!/usr/bin/env bash
# Fast iteration loop: prepare the checkout the way the harness does, then
# compile-check the Android cdylib. Does not build an APK.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$HOME/.bun/bin:/opt/zig:$PATH"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
export VSCODE_SRC="upstream"
# Zig's cache needs real Unix rename semantics; /mnt/d (DrvFs) fails with
# AccessDenied, so keep Cargo artifacts inside WSL's own filesystem.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rscode-android-target}"
SRC="$ROOT/source/rscode"

[[ -d "$SRC/.git" ]] || { echo "run the prefetch or build.sh once first" >&2; exit 1; }

# patches.sh and patches from the harness are functions in build-common.sh;
# use them directly so the dry-run/reuse rules stay in one place.
MODE=debug DRY_RUN=false APPNAME=RSCode PACKAGENAME=com.rscode.android
SRC_DIR="$SRC"
export MODE DRY_RUN APPNAME PACKAGENAME SRC_DIR
source "$ROOT/lib/patches.sh"
apply_patches_and_vendor

echo "==> cargo check (android, via cargo-ndk for the NDK compiler env)"
(cd "$SRC/native" && cargo ndk -t arm64-v8a -P 35 check -p android_shell)
echo TRY_BUILD_OK
