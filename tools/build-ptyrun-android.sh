#!/usr/bin/env bash
# Compile the PTY helper (tools/ptyrun/ptyrun.c) for Android arm64 and stage
# it as android/jniLibs/arm64-v8a/libptyrun.so.
#
# The terminal's node-pty shim spawns this helper instead of the shell
# directly: ptyrun gives the program a pseudo-terminal (isatty, line
# discipline, colours, job control, Ctrl-C, window size) while the editor
# still talks to ordinary pipes. It is a static ELF in nativeLibraryDir,
# the only place an app may execute files from on Android 10+.
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

say() { printf '%s\n' "$*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }

resolve_path() {
    local p="$1"
    case "$p" in
        /*) printf '%s' "$p" ;;
        *) printf '%s/%s' "$ROOT" "$p" ;;
    esac
}

JNI_LIBS_DIR="$(resolve_path "${RSCODE_JNI_LIBS_DIR:-android/jniLibs}")"
TARGET_SDK="${RSCODE_TARGET_SDK:-35}"
NDK_VERSION="${RSCODE_NDK_VERSION:-27.2.12479018}"
SOURCE="$ROOT/tools/ptyrun/ptyrun.c"
SKIP="false"
DRY_RUN="false"

usage() {
    cat <<USAGE
Usage: bash tools/build-ptyrun-android.sh [options]

Builds tools/ptyrun/ptyrun.c for aarch64 Android and stages:
  android/jniLibs/arm64-v8a/libptyrun.so

Options:
  --skip-ptyrun  Do nothing and exit 0
  --dry-run      Print the compiler command; create nothing
  -h, --help     Show this help

Environment:
  ANDROID_NDK_HOME / ANDROID_NDK_ROOT  NDK directory (else searched under the SDK)
  ANDROID_HOME / ANDROID_SDK_ROOT      SDK directory
  RSCODE_TARGET_SDK                    API level for the clang wrapper (default: 35)
  RSCODE_JNI_LIBS_DIR                  jniLibs dir (default: android/jniLibs)
USAGE
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --skip-ptyrun) SKIP="true" ;;
        --dry-run) DRY_RUN="true" ;;
        *) echo "ERROR: unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

if [[ "$SKIP" == "true" ]]; then
    say "build-ptyrun-android: --skip-ptyrun set; nothing to do."
    exit 0
fi

[[ -f "$SOURCE" ]] || fail "missing $SOURCE"

find_ndk() {
    local candidate sdk
    for candidate in "${ANDROID_NDK_HOME:-}" "${ANDROID_NDK_ROOT:-}"; do
        [[ -n "$candidate" && -d "$candidate/toolchains/llvm/prebuilt" ]] && { printf '%s' "$candidate"; return 0; }
    done
    for sdk in "${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}" "$HOME/Android/Sdk" /opt/android-sdk /usr/local/lib/android/sdk; do
        [[ -n "$sdk" && -d "$sdk/ndk" ]] || continue
        for candidate in "$sdk/ndk/$NDK_VERSION" "$sdk"/ndk/*; do
            [[ -d "$candidate/toolchains/llvm/prebuilt" ]] && { printf '%s' "$candidate"; return 0; }
        done
    done
    return 1
}

NDK="$(find_ndk || true)"
CLANG=""
if [[ -n "$NDK" ]]; then
    for api in "$TARGET_SDK" 35 34 33 30 28; do
        candidate="$(find "$NDK/toolchains/llvm/prebuilt" -maxdepth 3 -path "*/bin/aarch64-linux-android${api}-clang" -type f 2>/dev/null | head -n 1 || true)"
        if [[ -n "$candidate" ]]; then
            CLANG="$candidate"
            break
        fi
    done
fi

ABI_DIR="$JNI_LIBS_DIR/arm64-v8a"
OUT="$ABI_DIR/libptyrun.so"
if [[ "$DRY_RUN" == "true" ]]; then
    say "DRY RUN: printing the compiler command only; nothing will be created."
    say "  NDK=${NDK:-<not found>}"
    say "  clang=${CLANG:-<not found>}"
    say "+ ${CLANG:-<aarch64-linux-android-clang>} -static -Os -s -Wall -Wextra -o $OUT $SOURCE"
    exit 0
fi

[[ -n "$NDK" ]] || fail "no Android NDK found (set ANDROID_NDK_HOME or ANDROID_HOME)"
[[ -n "$CLANG" ]] || fail "no aarch64-linux-android*-clang under $NDK/toolchains/llvm/prebuilt"

case "$ABI_DIR" in
    "$ROOT"/*) ;;
    *) fail "refusing to stage into a path outside the repo: $ABI_DIR" ;;
esac
mkdir -p -- "$ABI_DIR"
say "==> ptyrun: $SOURCE -> $OUT"
"$CLANG" -static -Os -s -Wall -Wextra -o "$OUT" "$SOURCE"
chmod +x "$OUT"
say "Staged pty-run."
