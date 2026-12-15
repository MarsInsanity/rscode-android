#!/usr/bin/env bash
# Orchestrator: toolchain -> source -> patches -> packaging.
# Invoked only via build.sh (release) / build-debug.sh (debug). See LIB-README.md.
set -Eeuo pipefail

MODE="${1:-release}"
if [[ $# -gt 0 ]]; then shift; fi
if [[ "$MODE" != "release" && "$MODE" != "debug" ]]; then
    echo "ERROR: internal mode must be release or debug (got: $MODE)" >&2
    exit 2
fi

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export GIT_LFS_SKIP_SMUDGE=1

say() { printf '\n==> [%s] %s\n' "$1" "$2"; }
fail() { echo "ERROR: $*" >&2; exit 1; }
trap 'rc=$?; echo "ERROR: build stopped at line $LINENO: $BASH_COMMAND (exit $rc)" >&2; exit $rc' ERR

# User-facing options (env vars are the override hook for app/package names).
BUILD_SOURCE="stable"      # stable | main | tag | commit
SOURCE_REF=""              # tag, branch or commit when BUILD_SOURCE=tag|commit, else ""
APPNAME="${RSCODE_APPNAME:-RSCode}"
PACKAGENAME="${RSCODE_PACKAGENAME:-com.rscode.android}"
SKIP_EXTHOST="false"
DRY_RUN="false"
export RSCODE_APPNAME="$APPNAME" RSCODE_PACKAGENAME="$PACKAGENAME"

usage() {
    cat <<'USAGE'
Usage:
  bash build.sh [options]         release build
  bash build-debug.sh [options]   debug build

Source selection (default: -stable):
  -stable             Latest stable upstream release tag
  -tag=<tag>          Specific upstream tag, e.g. -tag=v1.150.0.1
  -main               Upstream main branch
  -commit=<sha>       Exact upstream commit (the patches' baseline)

Options:
  -appname=<name>     Display name (default follows RSCODE_APPNAME, else RSCode)
  -packagename=<pkg>  Android package (default: com.rscode.android)
  -skip-exthost       Skip the Bun extension-host build in packaging
  -dry-run            Print every command and resolved value; run nothing
  -h                  Show this help

Defaults: TARGET=aarch64-linux-android, API level 35,
NDK 27.2.12479018 (RSCODE_TARGET_SDK / RSCODE_NDK_VERSION override).
Signing: RSCODE_KEYSTORE, when set, is passed to Gradle; otherwise the
Gradle debug key signs (see android/app/build.gradle).

Examples:
  bash build.sh -dry-run
  bash build-debug.sh -main -skip-exthost
  bash build.sh -tag=v1.150.0.1 -appname=RSCode -packagename=com.example.rscode
USAGE
}

# Load modules (function definitions only; they run nothing at source time).
# shellcheck source=toolchain.sh
source "$ROOT/lib/toolchain.sh"
# shellcheck source=source.sh
source "$ROOT/lib/source.sh"
# shellcheck source=upstream.sh
source "$ROOT/lib/upstream.sh"
# shellcheck source=patches.sh
source "$ROOT/lib/patches.sh"
# shellcheck source=packaging.sh
source "$ROOT/lib/packaging.sh"

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help|-help) usage; exit 0 ;;
        -stable) BUILD_SOURCE="stable"; SOURCE_REF="" ;;
        -main|--main) BUILD_SOURCE="main"; SOURCE_REF="main" ;;
        -tag=*) BUILD_SOURCE="tag"; SOURCE_REF="${1#-tag=}" ;;
        -commit=*) BUILD_SOURCE="commit"; SOURCE_REF="${1#-commit=}" ;;
        -appname=*) APPNAME="${1#-appname=}"; export RSCODE_APPNAME="$APPNAME" ;;
        -packagename=*) PACKAGENAME="${1#-packagename=}"; export RSCODE_PACKAGENAME="$PACKAGENAME" ;;
        -skip-exthost|--skip-exthost) SKIP_EXTHOST="true" ;;
        -dry-run|--dry-run) DRY_RUN="true" ;;
        -*) echo "ERROR: unknown argument: $1" >&2; usage >&2; exit 2 ;;
        *) echo "ERROR: unexpected argument: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

# Validate before touching the filesystem or the toolchain, so a bad ref
# fails the same way in dry-run and real builds.
if [[ "$BUILD_SOURCE" == "tag" || "$BUILD_SOURCE" == "commit" ]]; then
    validate_ref "$SOURCE_REF" || exit 2
fi
if [[ -z "$APPNAME" ]]; then
    echo "ERROR: -appname= must not be empty" >&2; exit 2
fi
if [[ ! "$PACKAGENAME" =~ ^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$ ]]; then
    echo "ERROR: invalid package name '$PACKAGENAME' (expected e.g. com.rscode.android)" >&2
    exit 2
fi

if [[ "$DRY_RUN" == "true" ]]; then
    echo "DRY RUN: printing the commands and resolved values only; nothing will be run or created."
fi
echo "MODE=$MODE APPNAME=$APPNAME PACKAGENAME=$PACKAGENAME BUILD_SOURCE=$BUILD_SOURCE${SOURCE_REF:+ SOURCE_REF=$SOURCE_REF} SKIP_EXTHOST=$SKIP_EXTHOST DRY_RUN=$DRY_RUN"

say 1 "Toolchain"
init_toolchain

say 2 "Source"
checkout_source

say 3 "Patches and vendored crates"
apply_patches_and_vendor

say 4 "Prepare upstream checkout"
prepare_upstream

say 5 "Build and package"
build_exthost
build_native_library
stage_android_runtime
package_apk

if [[ "$DRY_RUN" == "true" ]]; then
    echo "Dry run complete; no clone, patch, cargo or gradle command was executed."
else
    echo "Build complete."
fi
