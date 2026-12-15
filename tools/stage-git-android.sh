#!/usr/bin/env bash
# Stage a reproducible aarch64 `git` into the Android APK inputs.
#
# Source (pinned): baulk/git-minimal release v2.56.1, musl-static
# aarch64 tarball. It is a fully static ELF (no libc/libm/libdl
# dependency), so it runs on any aarch64 Android device from the APK's
# nativeLibraryDir, which is the only place an app may exec from.
#
#   android/jniLibs/arm64-v8a/libgit.so          (git executable, static)
#   android/app/src/main/assets/git.zip          (libexec/git-core + templates
#                                                + CA bundle; extracted on
#                                                first launch)
#
# Why the split: Android 10+ (targetSdk >= 29) refuses exec from a
# normal app's files dir (W^X). Native code under nativeLibraryDir IS
# executable, so the binary goes in jniLibs (renamed to lib*.so so AGP
# packages and extracts it). Its helper trees are plain data and are
# packaged as one zip asset, which the Java host extracts to the app
# root on first launch (same pattern as out-exthost/ and node_modules/).
#
# Nothing downloaded is executed or evaluated: the tarball is only read
# (python3 tarfile, names checked), checksummed, and copied. All state
# stays under .cache/git-android/ (gitignored).
#
# Manual drop-in (no download): put files under
# .cache/git-android/manual/ and run with --manual:
#   libgit.so  (or: git, or: bin/git)   required, aarch64 static git
#   libexec/, share/                   optional helper trees
#
# See GIT-ANDROID.md for discovery (PATH / RSCODE_GIT_BIN) and limits.
set -euo pipefail
shopt -s nullglob

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

say() { printf '%s\n' "$*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }

# Pinned source.
GIT_VERSION="${RSCODE_GIT_VERSION:-2.56.1}"
GIT_TARBALL_NAME="git-minimal-musl-v${GIT_VERSION}-linux-aarch64.tar.xz"
GIT_TARBALL_URL="${RSCODE_GIT_URL:-https://github.com/baulk/git-minimal/releases/download/v${GIT_VERSION}/${GIT_TARBALL_NAME}}"
GIT_TARBALL_SHA256="${RSCODE_GIT_SHA256:-f62332d84b40c15e3d572dff87fe91d9ddead7da3b81d3123a7abe424e4e0a4e}"

# Resolve relative cache paths against ROOT like stage-runtime.sh does.
resolve_path() {
    local p="$1"
    case "$p" in
        /*) printf '%s' "$p" ;;
        *) printf '%s/%s' "$ROOT" "$p" ;;
    esac
}
CACHE_DIR="$(resolve_path "${RSCODE_GIT_CACHE:-.cache/git-android}")"
MANUAL_DIR="$(resolve_path "${RSCODE_GIT_MANUAL_DIR:-$CACHE_DIR/manual}")"
VERSION_DIR="$(resolve_path "${RSCODE_GIT_SRC_DIR:-$CACHE_DIR/$GIT_VERSION}")"
JNI_LIBS_DIR="$(resolve_path "${RSCODE_JNI_LIBS_DIR:-android/jniLibs}")"
ASSETS_DIR="$(resolve_path "${RSCODE_ASSETS_DIR:-android/app/src/main/assets}")"

SKIP_GIT="false"
MANUAL="false"
FORCE="false"
DRY_RUN="false"
TMP_EXTRACT=""

usage() {
    cat <<USAGE
Usage: bash tools/stage-git-android.sh [options]

Fetch (if needed) and stage the pinned aarch64 git into the APK inputs:
  android/jniLibs/arm64-v8a/libgit.so
  android/app/src/main/assets/git.zip

Options:
  --manual        Do not download; use the manual drop-in directory
                  $MANUAL_DIR (libgit.so or git or bin/git, aarch64)
  --force         Re-download and re-extract even if the cache looks done
  --skip-git      Do nothing and exit 0 (used by callers)
  --dry-run       Print the URL, checksum and paths; create nothing
  -h, --help      Show this help

Environment:
  RSCODE_GIT_CACHE      Cache dir (default: .cache/git-android)
  RSCODE_GIT_VERSION    Pinned version (default: $GIT_VERSION)
  RSCODE_GIT_URL        Tarball URL (default: pinned release asset)
  RSCODE_GIT_SHA256     Pinned SHA256 (default: $GIT_TARBALL_SHA256)
  RSCODE_GIT_SRC_DIR    Extracted tree (default: \$RSCODE_GIT_CACHE/\$version)
  RSCODE_GIT_MANUAL_DIR Manual drop-in dir (default: \$RSCODE_GIT_CACHE/manual)
  RSCODE_JNI_LIBS_DIR   jniLibs dir (default: android/jniLibs)
  RSCODE_ASSETS_DIR     Assets dir (default: android/app/src/main/assets)
USAGE
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --manual) MANUAL="true" ;;
        --force) FORCE="true" ;;
        --skip-git) SKIP_GIT="true" ;;
        --dry-run) DRY_RUN="true" ;;
        *) echo "ERROR: unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

if [[ "$SKIP_GIT" == "true" ]]; then
    say "stage-git-android: --skip-git set; nothing to do."
    exit 0
fi

if [[ ! "$GIT_TARBALL_SHA256" =~ ^[0-9a-f]{64}$ ]]; then
    fail "the pinned SHA256 is not 64 lowercase hex characters: $GIT_TARBALL_SHA256"
fi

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

find_git_bin() {
    local src="$1" cand
    for cand in \
        "$src/libgit.so" "$src/git" "$src/bin/libgit.so" "$src/bin/git"; do
        if [[ -f "$cand" ]]; then
            printf '%s' "$cand"
            return 0
        fi
    done
    return 1
}

verify_elf() {
    local f="$1"
    if command -v readelf >/dev/null 2>&1; then
        if readelf -h "$f" 2>/dev/null | grep -qi 'aarch64\|AArch64'; then
            say "  ELF verified: AArch64 ($f)"
        else
            say "  WARNING: could not confirm AArch64 via readelf for $f (continuing)"
        fi
    elif command -v file >/dev/null 2>&1; then
        if file "$f" 2>/dev/null | grep -qi 'aarch64\|arm64'; then
            say "  ELF verified: AArch64 ($f)"
        else
            say "  WARNING: could not confirm AArch64 via file for $f (continuing)"
        fi
    else
        say "  WARNING: no readelf/file available; skipping ELF verification for $f"
    fi
}

# Dry-run: print the plan and exit before touching the filesystem.
if [[ "$DRY_RUN" == "true" ]]; then
    say "DRY RUN: printing the copies only; nothing will be created, removed or overwritten."
    say "  GIT_VERSION=$GIT_VERSION JNI_LIBS_DIR=$JNI_LIBS_DIR ASSETS_DIR=$ASSETS_DIR"
    say "  CACHE_DIR=$CACHE_DIR MANUAL_DIR=$MANUAL_DIR VERSION_DIR=$VERSION_DIR"
    if [[ "$MANUAL" == "true" ]]; then
        say "  manual drop-in dir: $MANUAL_DIR"
        say "  required:           $MANUAL_DIR/libgit.so (or git, or bin/git), aarch64 static git"
    else
        say "  url:      $GIT_TARBALL_URL"
        say "  sha256:  $GIT_TARBALL_SHA256"
        say "  tarball:  $CACHE_DIR/downloads/$GIT_TARBALL_NAME"
        say "  version:  $VERSION_DIR"
    fi
    say "  stage:    $VERSION_DIR -> $JNI_LIBS_DIR/arm64-v8a/libgit.so"
    say "  stage:    $VERSION_DIR -> $ASSETS_DIR/git.zip"
    exit 0
fi

# Manual drop-in path.
if [[ "$MANUAL" == "true" ]]; then
    say "manual drop-in: $MANUAL_DIR"
    git_bin="$(find_git_bin "$MANUAL_DIR" || true)"
    [[ -n "$git_bin" ]] || fail "manual drop-in needs $MANUAL_DIR/libgit.so (or git, or bin/git), an aarch64 static git binary. See GIT-ANDROID.md."
    mkdir -p "$VERSION_DIR"
    # Copy the whole manual tree so helper paths stay intact.
    if [[ "$MANUAL_DIR" != "$VERSION_DIR" ]]; then
        cp -a -- "$MANUAL_DIR/." "$VERSION_DIR/"
    fi
fi

# Download path.
if [[ "$MANUAL" != "true" ]]; then
    git_bin="$(find_git_bin "$VERSION_DIR" || true)"
    if [[ -z "$git_bin" || "$FORCE" == "true" ]]; then
        if [[ "$FORCE" != "true" && -n "$git_bin" ]]; then
            : # already present
        fi
        if [[ -z "$git_bin" || "$FORCE" == "true" ]]; then
            command -v curl >/dev/null 2>&1 || fail "curl is required to download git."
            command -v python3 >/dev/null 2>&1 || fail "python3 is required to extract the tarball safely."
            mkdir -p "$CACHE_DIR/downloads"
            TARBALL_PATH="$CACHE_DIR/downloads/$GIT_TARBALL_NAME"
            need_download="true"
            if [[ -f "$TARBALL_PATH" && "$FORCE" != "true" ]]; then
                if [[ "$(sha256_of "$TARBALL_PATH")" == "$GIT_TARBALL_SHA256" ]]; then
                    say "cached tarball already matches the pinned SHA256: $TARBALL_PATH"
                    need_download="false"
                else
                    say "cached tarball does not match the pinned SHA256; downloading again."
                fi
            fi
            if [[ "$need_download" == "true" ]]; then
                say "downloading $GIT_TARBALL_URL"
                curl -fsSL --retry 3 -o "$TARBALL_PATH.tmp" "$GIT_TARBALL_URL" \
                    || fail "download failed: $GIT_TARBALL_URL"
                mv -f -- "$TARBALL_PATH.tmp" "$TARBALL_PATH"
            fi
            actual="$(sha256_of "$TARBALL_PATH")"
            [[ "$actual" == "$GIT_TARBALL_SHA256" ]] \
                || fail "SHA256 mismatch for $GIT_TARBALL_NAME: got $actual, pinned $GIT_TARBALL_SHA256. Refusing to use it."
            say "SHA256 verified: $actual"

            TMP_EXTRACT="$(mktemp -d "${TMPDIR:-/tmp}/rscode-git.XXXXXX")"
            say "extracting (nothing is executed)..."
            python3 - "$TARBALL_PATH" "$TMP_EXTRACT" "$GIT_VERSION" <<'PY'
import sys, tarfile
from pathlib import Path

tar_path, dest, version = sys.argv[1], Path(sys.argv[2]), sys.argv[3]
with tarfile.open(tar_path, "r:xz") as tf:
    for member in tf.getmembers():
        # Reject absolute names and path traversal outright.
        parts = Path(member.name).parts
        if Path(member.name).is_absolute() or ".." in parts:
            sys.exit(f"unsafe tar entry: {member.name}")
        # Strip the top-level version directory for a stable layout.
        if parts and parts[0].startswith("git-minimal-musl-"):
            rel = Path(*parts[1:]) if len(parts) > 1 else None
        else:
            rel = Path(*parts)
        if rel is None or str(rel) == ".":
            continue
        target = dest / rel
        if member.isdir():
            target.mkdir(parents=True, exist_ok=True)
            continue
        if member.issym() or member.islnk():
            target.parent.mkdir(parents=True, exist_ok=True)
            if target.exists() or target.is_symlink():
                target.unlink()
            target.symlink_to(member.linkname)
            continue
        if not member.isfile():
            continue
        target.parent.mkdir(parents=True, exist_ok=True)
        with tf.extractfile(member) as src, open(target, "wb") as out:
            out.write(src.read())
PY
            # Move extracted content into VERSION_DIR.
            mkdir -p "$VERSION_DIR"
            cp -a -- "$TMP_EXTRACT/." "$VERSION_DIR/"
            rm -rf -- "$TMP_EXTRACT"
            TMP_EXTRACT=""
        fi
    fi
fi

# Resolve the binary again after fetch/manual.
git_bin="$(find_git_bin "$VERSION_DIR" || true)"
[[ -n "$git_bin" ]] || fail "no git binary found in $VERSION_DIR. Run with --manual and place libgit.so (aarch64) there, or check the download."

verify_elf "$git_bin"

# Stage into APK inputs.
ABI_DIR="$JNI_LIBS_DIR/arm64-v8a"
ensure_under_root "$ABI_DIR"
ensure_under_root "$ASSETS_DIR"

if [[ ! -d "$ABI_DIR" ]]; then
    mkdir -p -- "$ABI_DIR"
else
    :
fi

say "==> git: $git_bin -> $ABI_DIR/libgit.so"
cp -f -- "$git_bin" "$ABI_DIR/libgit.so"
chmod +x "$ABI_DIR/libgit.so"

# Stage helper tree as one zip asset (idempotent: clear owned paths).
if [[ -d "$ASSETS_DIR" ]]; then
    rm -f -- "$ASSETS_DIR/git.zip"
fi
mkdir -p -- "$ASSETS_DIR"
say "==> git helpers: $VERSION_DIR -> $ASSETS_DIR/git.zip"
if command -v zip >/dev/null 2>&1; then
    # -y stores symlinks as symlinks; without it each helper would duplicate
    # the 4.7 MB git binary and the archive would exceed 400 MB.
    (cd -- "$VERSION_DIR" && zip -qry "$ASSETS_DIR/git.zip" .) \
        || fail "could not zip the git helper tree"
else
    # Fall back to tar if zip is unavailable (unlikely on the build host).
    (cd -- "$VERSION_DIR" && tar -caf "$ASSETS_DIR/git.tar.xz" .) \
        || fail "could not archive the git helper tree (zip missing)"
    say "  WARNING: zip not found; staged $ASSETS_DIR/git.tar.xz instead"
fi

say "Staged git. Next: package with Gradle (see GIT-ANDROID.md for runtime discovery)."
