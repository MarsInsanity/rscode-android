#!/usr/bin/env bash
# Stage a pinned aarch64 `fastfetch` into the Android APK inputs.
#
# Source (pinned): fastfetch-cli/fastfetch release 2.72.0,
# fastfetch-android-aarch64.tar.gz. Its binary links only Android system
# libraries (libc, libm, libdl, libjnigraphics, libmediandk,
# libcamera2ndk), so it runs on device from the APK's nativeLibraryDir,
# the only place an app may exec from on Android 10+.
#
#   android/jniLibs/arm64-v8a/libfastfetch.so   (fastfetch executable)
#
# GpuiBridge.gitBinDir() creates a `fastfetch` symlink beside `git` in the
# directory runtime.rs puts on PATH, so the terminal's shell finds it.
#
# Manual drop-in (no download): put an aarch64 fastfetch at
# .cache/fastfetch-android/manual/fastfetch and run with --manual.
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

say() { printf '%s\n' "$*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }

FF_VERSION="${RSCODE_FASTFETCH_VERSION:-2.72.0}"
FF_TARBALL_NAME="fastfetch-android-aarch64.tar.gz"
FF_TARBALL_URL="${RSCODE_FASTFETCH_URL:-https://github.com/fastfetch-cli/fastfetch/releases/download/${FF_VERSION}/${FF_TARBALL_NAME}}"
FF_TARBALL_SHA256="${RSCODE_FASTFETCH_SHA256:-0706eb7ea93a816f54faf8063e594a22651341db8c9097be48c0f8e537ce4ceb}"

resolve_path() {
    local p="$1"
    case "$p" in
        /*) printf '%s' "$p" ;;
        *) printf '%s/%s' "$ROOT" "$p" ;;
    esac
}
CACHE_DIR="$(resolve_path "${RSCODE_FASTFETCH_CACHE:-.cache/fastfetch-android}")"
MANUAL_DIR="$(resolve_path "${RSCODE_FASTFETCH_MANUAL_DIR:-$CACHE_DIR/manual}")"
VERSION_DIR="$(resolve_path "${RSCODE_FASTFETCH_SRC_DIR:-$CACHE_DIR/$FF_VERSION}")"
JNI_LIBS_DIR="$(resolve_path "${RSCODE_JNI_LIBS_DIR:-android/jniLibs}")"

SKIP="false"
MANUAL="false"
FORCE="false"
DRY_RUN="false"
TMP_EXTRACT=""

usage() {
    cat <<USAGE
Usage: bash tools/stage-fastfetch-android.sh [options]

Fetch (if needed) and stage the pinned aarch64 fastfetch into the APK inputs:
  android/jniLibs/arm64-v8a/libfastfetch.so

Options:
  --manual     Do not download; use $MANUAL_DIR/fastfetch (or libfastfetch.so)
  --force      Re-download and re-extract even if the cache looks done
  --skip-fastfetch  Do nothing and exit 0
  --dry-run    Print the URL, checksum and paths; create nothing
  -h, --help   Show this help

Environment:
  RSCODE_FASTFETCH_CACHE    Cache dir (default: .cache/fastfetch-android)
  RSCODE_FASTFETCH_VERSION  Pinned version (default: $FF_VERSION)
  RSCODE_FASTFETCH_URL      Tarball URL
  RSCODE_FASTFETCH_SHA256   Pinned tarball SHA256
  RSCODE_FASTFETCH_SRC_DIR  Extracted dir (default: \$CACHE_DIR/\$version)
  RSCODE_FASTFETCH_MANUAL_DIR  Manual drop-in dir (default: \$CACHE_DIR/manual)
  RSCODE_JNI_LIBS_DIR       jniLibs dir (default: android/jniLibs)
USAGE
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --manual) MANUAL="true" ;;
        --force) FORCE="true" ;;
        --skip-fastfetch) SKIP="true" ;;
        --dry-run) DRY_RUN="true" ;;
        *) echo "ERROR: unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

if [[ "$SKIP" == "true" ]]; then
    say "stage-fastfetch-android: --skip-fastfetch set; nothing to do."
    exit 0
fi

[[ "$FF_TARBALL_SHA256" =~ ^[0-9a-f]{64}$ ]] \
    || fail "the pinned SHA256 is not 64 lowercase hex characters: $FF_TARBALL_SHA256"

sha256_of() {
    local file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print $1}'
    elif command -v python3 >/dev/null 2>&1; then
        python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$file"
    else
        fail "need sha256sum or python3 to verify the download"
    fi
}

ensure_under_root() {
    local p="$1"
    case "$p" in
        "$ROOT"/*) return 0 ;;
        *) fail "refusing to stage into a path outside the repo: $p" ;;
    esac
}

cleanup() {
    if [[ -n "${TMP_EXTRACT:-}" && -d "${TMP_EXTRACT:-}" ]]; then
        rm -rf -- "$TMP_EXTRACT"
    fi
}
trap cleanup EXIT

verify_elf() {
    local f="$1"
    if command -v readelf >/dev/null 2>&1; then
        readelf -h "$f" 2>/dev/null | grep -qi 'AArch64' \
            || fail "$f is not an AArch64 ELF (readelf)"
        say "  ELF verified: AArch64 ($f)"
    elif command -v file >/dev/null 2>&1; then
        file "$f" 2>/dev/null | grep -qi 'aarch64\|arm64' \
            || fail "$f is not an AArch64 ELF (file)"
        say "  ELF verified: AArch64 ($f)"
    else
        say "  WARNING: no readelf/file available; skipping ELF verification for $f"
    fi
}

if [[ "$DRY_RUN" == "true" ]]; then
    say "DRY RUN: printing the copies only; nothing will be created, removed or overwritten."
    say "  FASTFETCH_VERSION=$FF_VERSION JNI_LIBS_DIR=$JNI_LIBS_DIR"
    say "  CACHE_DIR=$CACHE_DIR MANUAL_DIR=$MANUAL_DIR VERSION_DIR=$VERSION_DIR"
    if [[ "$MANUAL" == "true" ]]; then
        say "  manual drop-in dir: $MANUAL_DIR"
        say "  required:           $MANUAL_DIR/fastfetch (aarch64)"
    else
        say "  url:      $FF_TARBALL_URL"
        say "  sha256:   $FF_TARBALL_SHA256"
        say "  tarball:  $CACHE_DIR/downloads/$FF_TARBALL_NAME"
    fi
    say "  stage:    $VERSION_DIR/fastfetch -> $JNI_LIBS_DIR/arm64-v8a/libfastfetch.so"
    exit 0
fi

if [[ "$MANUAL" == "true" ]]; then
    ff_bin=""
    for cand in "$MANUAL_DIR/fastfetch" "$MANUAL_DIR/libfastfetch.so"; do
        [[ -f "$cand" ]] && { ff_bin="$cand"; break; }
    done
    [[ -n "$ff_bin" ]] || fail "manual drop-in needs $MANUAL_DIR/fastfetch (aarch64)"
    mkdir -p "$VERSION_DIR"
    cp -f -- "$ff_bin" "$VERSION_DIR/fastfetch"
    chmod +x "$VERSION_DIR/fastfetch"
else
    if [[ ! -s "$VERSION_DIR/fastfetch" || "$FORCE" == "true" ]]; then
        command -v curl >/dev/null 2>&1 || fail "curl is required to download fastfetch."
        command -v python3 >/dev/null 2>&1 || fail "python3 is required to extract the tarball safely."
        mkdir -p "$CACHE_DIR/downloads"
        TARBALL_PATH="$CACHE_DIR/downloads/$FF_TARBALL_NAME"
        need_download="true"
        if [[ -f "$TARBALL_PATH" && "$FORCE" != "true" ]]; then
            if [[ "$(sha256_of "$TARBALL_PATH")" == "$FF_TARBALL_SHA256" ]]; then
                say "cached tarball already matches the pinned SHA256: $TARBALL_PATH"
                need_download="false"
            else
                say "cached tarball does not match the pinned SHA256; downloading again."
            fi
        fi
        if [[ "$need_download" == "true" ]]; then
            say "downloading $FF_TARBALL_URL"
            curl -fsSL --retry 3 -o "$TARBALL_PATH.tmp" "$FF_TARBALL_URL" \
                || fail "download failed: $FF_TARBALL_URL"
            mv -f -- "$TARBALL_PATH.tmp" "$TARBALL_PATH"
        fi
        actual="$(sha256_of "$TARBALL_PATH")"
        [[ "$actual" == "$FF_TARBALL_SHA256" ]] \
            || fail "SHA256 mismatch for $FF_TARBALL_NAME: got $actual, pinned $FF_TARBALL_SHA256. Refusing to use it."
        say "SHA256 verified: $actual"

        TMP_EXTRACT="$(mktemp -d "${TMPDIR:-/tmp}/rscode-fastfetch.XXXXXX")"
        python3 - "$TARBALL_PATH" "$TMP_EXTRACT" <<'PY'
import sys, tarfile
from pathlib import Path

tar_path, dest = sys.argv[1], Path(sys.argv[2])
wanted = ("usr/bin/fastfetch", "usr/share/licenses/fastfetch/LICENSE")
found = {}
with tarfile.open(tar_path, "r:gz") as tf:
    for member in tf.getmembers():
        parts = Path(member.name).parts
        if Path(member.name).is_absolute() or ".." in parts:
            sys.exit(f"unsafe tar entry: {member.name}")
        for suffix in wanted:
            if member.name.endswith("/" + suffix) and member.isfile():
                found[suffix] = member
                out = dest / Path(suffix).name
                with tf.extractfile(member) as src, open(out, "wb") as f:
                    f.write(src.read())
if "usr/bin/fastfetch" not in found:
    sys.exit("fastfetch binary not found in the tarball")
PY
        mkdir -p "$VERSION_DIR"
        cp -f -- "$TMP_EXTRACT/fastfetch" "$VERSION_DIR/fastfetch"
        if [[ -f "$TMP_EXTRACT/LICENSE" ]]; then
            cp -f -- "$TMP_EXTRACT/LICENSE" "$VERSION_DIR/LICENSE"
        fi
        chmod +x "$VERSION_DIR/fastfetch"
        rm -rf -- "$TMP_EXTRACT"
        TMP_EXTRACT=""
    fi
fi

ff_bin="$VERSION_DIR/fastfetch"
[[ -s "$ff_bin" ]] || fail "no fastfetch binary at $ff_bin"
verify_elf "$ff_bin"

ABI_DIR="$JNI_LIBS_DIR/arm64-v8a"
ensure_under_root "$ABI_DIR"
mkdir -p -- "$ABI_DIR"
say "==> fastfetch: $ff_bin -> $ABI_DIR/libfastfetch.so"
cp -f -- "$ff_bin" "$ABI_DIR/libfastfetch.so"
chmod +x "$ABI_DIR/libfastfetch.so"
say "Staged fastfetch."
