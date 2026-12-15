#!/usr/bin/env bash
# Stage the Android Node runtime and the extension-host assets into
# the Gradle project, ready to be packaged into the APK.
#
#   android/jniLibs/arm64-v8a/libnode_bin.so     (node executable, PIE)
#   android/jniLibs/arm64-v8a/libnode.so         (Node core library)
#   android/jniLibs/arm64-v8a/libc++_shared.so   (C++ runtime)
#   android/app/src/main/assets/product.json     (VS Code product)
#   android/app/src/main/assets/package.json     (VS Code version)
#   android/app/src/main/assets/extensions/      (built-in extensions)
#   android/app/src/main/assets/out-exthost/     (exthost bundle; its
#                                                 node_modules symlink
#                                                 is NOT copied here)
#   android/app/src/main/assets/node_modules/    (VS Code packages,
#                                                 beside out-exthost; the
#                                                 Java host's shims are
#                                                 baked in at their paths)
#
# Why the split: Android 10+ (targetSdk >= 29) refuses exec from a
# normal app's files dir (W^X). Native code under
# /data/app/<pkg>/lib/arm64/ IS executable, so the binary and its
# libraries go in jniLibs; plain JS/JSON assets are not executed
# directly and Gradle packages them as assets, which the Java host
# extracts to files/app-root/ at first launch (RSCODE_APP_ROOT).
# The node_modules tree is copied once, beside out-exthost: Node's
# parent-directory lookup and NODE_PATH both find it from
# out-exthost/bootstrap-exthost.js.
#
# Idempotent: the paths above owned by this script are cleared and
# recopied on every run. Nothing else in jniLibs or assets/ is
# touched (librscode_android.so from cargo-ndk stays put).
#
# Run after tools/fetch-node-android.sh and after the exthost build
# (bun port/tools/build-exthost), before Gradle packaging. Order
# against cargo-ndk does not matter except for libc++_shared.so:
# if cargo-ndk already placed a different copy, this script warns
# and overwrites with the copy the launcher was linked against.
#
# See docs/EXTENSION-HOST.md.
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

say() { printf '%s\n' "$*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }

SKIP_NODE="false"
SKIP_ASSETS="false"
SKIP_GIT="false"
DRY_RUN="false"
STAGE_NODE_MODULES="${RSCODE_STAGE_NODE_MODULES:-1}"

# Resolve a possibly relative path against the repo root.
resolve_path() {
    local p="$1"
    case "$p" in
        /*) printf '%s' "$p" ;;
        *) printf '%s/%s' "$ROOT" "$p" ;;
    esac
}

NODE_VERSION="${RSCODE_NODE_VERSION:-24.20.0-0}"
# Only used to warn when the cached libc++_shared.so is not the pinned NDK's.
NDK_VERSION="${RSCODE_NDK_VERSION:-27.2.12479018}"
CACHE_DIR="$(resolve_path "${RSCODE_NODE_CACHE:-.cache/node-android}")"
NODE_SRC_DIR="$(resolve_path "${RSCODE_NODE_SRC_DIR:-$CACHE_DIR/$NODE_VERSION}")"
JNI_LIBS_DIR="$(resolve_path "${RSCODE_JNI_LIBS_DIR:-android/jniLibs}")"
ASSETS_DIR="$(resolve_path "${RSCODE_ASSETS_DIR:-android/app/src/main/assets}")"
VSCODE_SRC_DIR="$(resolve_path "${RSCODE_VSCODE_SRC_DIR:-source/rscode/upstream}")"

# Entry points the Java host replaces after extraction, as
# <asset under the assets dir>:<entry in node_modules.zip>. Mirrors the
# shims array in GpuiBridge.extractAppAssets (android/app/src/main/java/
# com/rscode/android/GpuiBridge.java) - keep the two in sync, the test
# tests/test_node_runtime.py compares them.
NODE_MODULE_SHIMS=(
    "spdlog-shim.js:@vscode/spdlog/index.js"
    "shims/native-watchdog.js:@vscode/native-watchdog/index.js"
    "shims/node-pty.js:node-pty/lib/index.js"
    "shims/parcel-watcher.js:@parcel/watcher/index.js"
    "shims/keytar.js:keytar/index.js"
    "shims/native-keymap.js:native-keymap/index.js"
    "shims/policy-watcher.js:@vscode/policy-watcher/index.js"
    "shims/sqlite3.js:@vscode/sqlite3/index.js"
)

# The exthost build writes out-exthost/ inside the RSCode checkout
# (source/rscode/out-exthost); a repo-root out-exthost/ is also
# accepted. RSCODE_EXTHOST_DIR overrides both.
if [[ -n "${RSCODE_EXTHOST_DIR:-}" ]]; then
    EXTHOST_DIR="$(resolve_path "$RSCODE_EXTHOST_DIR")"
elif [[ -f "$ROOT/out-exthost/bootstrap-exthost.js" ]]; then
    EXTHOST_DIR="$ROOT/out-exthost"
else
    EXTHOST_DIR="$ROOT/source/rscode/out-exthost"
fi

usage() {
    cat <<USAGE
Usage: bash tools/stage-runtime.sh [options]

Copy the fetched Node runtime into android/jniLibs/arm64-v8a/ and
the extension-host assets into android/app/src/main/assets/.
Idempotent; --dry-run prints every copy and changes nothing.

Options:
  --skip-node       Stage only the assets, not the Node binaries
  --skip-assets     Stage only the Node binaries, not the assets
  --skip-git        Skip staging the aarch64 git binary and helpers
  --dry-run         Print what would be copied; create nothing
  -h, --help        Show this help

Environment:
  RSCODE_NODE_CACHE         Fetch cache (default: .cache/node-android)
  RSCODE_NODE_VERSION       Mobile build version (default: $NODE_VERSION)
  RSCODE_NODE_SRC_DIR       Runtime dir (default: \$RSCODE_NODE_CACHE/\$RSCODE_NODE_VERSION)
  RSCODE_JNI_LIBS_DIR       jniLibs dir (default: android/jniLibs)
  RSCODE_ASSETS_DIR         Assets dir (default: android/app/src/main/assets)
  RSCODE_EXTHOST_DIR        Exthost build output (default: ./out-exthost
                            if present, else source/rscode/out-exthost)
  RSCODE_VSCODE_SRC_DIR     VS Code checkout (default: source/rscode/upstream)
  RSCODE_STAGE_NODE_MODULES 0 to skip copying node_modules (default: 1)
  RSCODE_NDK_VERSION       NDK the Node runtime was built with (default: 27.2.12479018;
                           only used to warn about a stale libc++_shared.so)
USAGE
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --skip-node) SKIP_NODE="true" ;;
        --skip-assets) SKIP_ASSETS="true" ;;
        --skip-git) SKIP_GIT="true" ;;
        --dry-run) DRY_RUN="true" ;;
        *) echo "ERROR: unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

# Refuse to delete outside the repo: every rm -rf below targets a
# path this script constructed, and this keeps a bad env override
# from aiming it at unrelated trees.
ensure_under_root() {
    local p="$1"
    case "$p" in
        "$ROOT"/*) return 0 ;;
        *) fail "refusing to stage into a path outside the repo: $p (set RSCODE_*_DIR inside the repo, or run from a copy of it)" ;;
    esac
}

run() {
    if [[ "$DRY_RUN" == "true" ]]; then
        printf '+ %s\n' "$*"
    else
        say "+ $*"
        "$@"
    fi
}

# A Windows-mounted (DrvFs) assets tree occasionally refuses rm -rf because a
# directory is briefly non-empty. Retry after restoring write permissions.
safe_rm_rf() {
    local target="$1" i
    ensure_under_root "$target"
    [[ -e "$target" ]] || return 0
    for i in 1 2 3 4; do
        rm -rf -- "$target" 2>/dev/null && return 0
        chmod -R u+w -- "$target" 2>/dev/null || true
    done
    fail "could not remove $target after 4 attempts"
}

stage_node() {
    say "==> Node runtime: $NODE_SRC_DIR -> $JNI_LIBS_DIR/arm64-v8a/"
    local f source_marker=""
    if [[ -f "$NODE_SRC_DIR/libc++_shared.source" ]]; then
        source_marker="$(cat -- "$NODE_SRC_DIR/libc++_shared.source")"
        case "$source_marker" in
            manual:*|*"$NDK_VERSION"*) ;;
            *)
                say "  WARNING: cached libc++_shared.so came from $source_marker, not NDK $NDK_VERSION."
                say "           Re-run bash tools/fetch-node-android.sh to refresh it before staging."
                ;;
        esac
    fi
    for f in libnode.so libnode_bin.so libc++_shared.so; do
        if [[ ! -s "$NODE_SRC_DIR/$f" ]]; then
            if [[ "$DRY_RUN" == "true" ]]; then
                say "  NOTE: $NODE_SRC_DIR/$f missing (a real run would fail here; run tools/fetch-node-android.sh first)"
            else
                fail "$NODE_SRC_DIR/$f missing or empty. Run: bash tools/fetch-node-android.sh"
            fi
        fi
    done
    local abi_dir="$JNI_LIBS_DIR/arm64-v8a"
    ensure_under_root "$abi_dir"
    if [[ "$DRY_RUN" != "true" ]]; then
        mkdir -p -- "$abi_dir"
    else
        say "+ mkdir -p $abi_dir"
    fi
    for f in libnode.so libnode_bin.so libc++_shared.so; do
        if [[ "$f" == "libc++_shared.so" && -f "$abi_dir/$f" ]] && ! cmp -s -- "$NODE_SRC_DIR/$f" "$abi_dir/$f"; then
            say "  WARNING: $abi_dir/$f already exists and differs (cargo-ndk copy?); overwriting with the launcher's copy."
        fi
        run cp -f -- "$NODE_SRC_DIR/$f" "$abi_dir/$f"
    done
    run chmod +x "$abi_dir/libnode_bin.so"
}

# zip reads a leading @ in a pattern as a pattern-file name; a character
# class matches the same entry without that meaning.
zip_exclude_pattern() {
    case "$1" in
        @*) printf '[@]%s' "${1#@}" ;;
        *) printf '%s' "$1" ;;
    esac
}

# Zip node_modules with the Java host's shims already at their target
# paths: first-launch extraction then installs a working tree in one
# pass, instead of copying the shims only after the whole unzip.
stage_node_modules_zip() {
    local modules_src="$1"
    local excludes=() shims=() entry asset target shim_tmp
    for entry in "${NODE_MODULE_SHIMS[@]}"; do
        asset="$ASSETS_DIR/${entry%%:*}"
        target="${entry#*:}"
        excludes+=(-x "$(zip_exclude_pattern "$target")")
        if [[ -f "$asset" ]]; then
            shims+=("$asset:$target")
        else
            say "  WARNING: shim source missing: $asset (the Java host still applies it after extraction)"
        fi
    done
    if [[ "$DRY_RUN" == "true" ]]; then
        say "+ (cd $modules_src && zip -qr $ASSETS_DIR/node_modules.zip . ${excludes[*]})"
        for entry in "${shims[@]+"${shims[@]}"}"; do
            say "+ add ${entry%%:*} as ${entry#*:} inside node_modules.zip"
        done
        return 0
    fi
    (cd -- "$modules_src" && zip -qr "$ASSETS_DIR/node_modules.zip" . "${excludes[@]}") \
        || fail "could not zip node_modules"
    (( ${#shims[@]} > 0 )) || return 0
    shim_tmp="$(mktemp -d "${TMPDIR:-/tmp}/rscode-shims.XXXXXX")"
    for entry in "${shims[@]}"; do
        target="${entry#*:}"
        mkdir -p -- "$shim_tmp/$(dirname -- "$target")"
        cp -f -- "${entry%%:*}" "$shim_tmp/$target"
    done
    if ! (cd -- "$shim_tmp" && zip -qr "$ASSETS_DIR/node_modules.zip" .); then
        rm -rf -- "$shim_tmp"
        fail "could not add the shims to node_modules.zip"
    fi
    rm -rf -- "$shim_tmp"
}

stage_assets() {
    say "==> Assets: exthost $EXTHOST_DIR, VS Code $VSCODE_SRC_DIR -> $ASSETS_DIR/"
    # In dry-run these are notes, not failures: the plan is printed
    # even on a machine with no checkout yet (harness convention).
    if [[ ! -f "$EXTHOST_DIR/bootstrap-exthost.js" ]]; then
        [[ "$DRY_RUN" == "true" ]] \
            && say "  NOTE: $EXTHOST_DIR/bootstrap-exthost.js not found (a real run would fail here; build the exthost or set RSCODE_EXTHOST_DIR)" \
            || fail "$EXTHOST_DIR/bootstrap-exthost.js not found. Build the extension host first (bun port/tools/build-exthost in the RSCode checkout), or set RSCODE_EXTHOST_DIR."
    fi
    if [[ ! -f "$VSCODE_SRC_DIR/product.json" ]]; then
        [[ "$DRY_RUN" == "true" ]] \
            && say "  NOTE: $VSCODE_SRC_DIR/product.json not found (a real run would fail here)" \
            || fail "$VSCODE_SRC_DIR/product.json not found. The VS Code checkout is expected under source/rscode/upstream (set RSCODE_VSCODE_SRC_DIR otherwise)."
    fi
    if [[ ! -d "$VSCODE_SRC_DIR/extensions" ]]; then
        [[ "$DRY_RUN" == "true" ]] \
            && say "  NOTE: $VSCODE_SRC_DIR/extensions not found (a real run would fail here)" \
            || fail "$VSCODE_SRC_DIR/extensions not found; built-in extensions cannot be staged."
    fi
    command -v tar >/dev/null 2>&1 || fail "tar is required to copy out-exthost without its node_modules symlink."
    ensure_under_root "$ASSETS_DIR"

    local owned d
    for d in out-exthost node_modules extensions node_modules.zip extensions.zip themes.zip codicons.zip exthost.zip webview-pre; do
        if [[ "$DRY_RUN" == "true" ]]; then
            say "+ rm -rf $ASSETS_DIR/$d  # previously staged copy"
        else
            safe_rm_rf "$ASSETS_DIR/$d"
        fi
    done
    if [[ "$DRY_RUN" == "true" ]]; then
        say "+ rm -f $ASSETS_DIR/product.json $ASSETS_DIR/package.json"
        say "+ mkdir -p $ASSETS_DIR/out-exthost"
        say "+ (cd $EXTHOST_DIR && tar --exclude='./node_modules' -cf - .) | (cd $ASSETS_DIR/out-exthost && tar -xf -)"
        say "+ (cd $VSCODE_SRC_DIR/extensions && zip -qr $ASSETS_DIR/extensions.zip .)  # one APK entry, not 20k"
        say "+ cp $VSCODE_SRC_DIR/src/vs/workbench/contrib/webview/browser/pre/* $ASSETS_DIR/webview-pre/  # webview host page"
        say "+ cp $VSCODE_SRC_DIR/product.json $ASSETS_DIR/product.json"
        if [[ -f "$VSCODE_SRC_DIR/package.json" ]]; then
            say "+ cp $VSCODE_SRC_DIR/package.json $ASSETS_DIR/package.json"
        else
            say "+ cp $VSCODE_SRC_DIR/package.json $ASSETS_DIR/package.json  # NOTE: missing in the checkout, would be skipped"
        fi
        if [[ "$STAGE_NODE_MODULES" == "1" ]]; then
            say "+ (cd <node_modules> && zip -qr $ASSETS_DIR/node_modules.zip .)  # one APK entry, not 112k"
        fi
        return 0
    fi

    # out-exthost is packaged as exthost.zip below and expanded on device.
    mkdir -p -- "$ASSETS_DIR"
    # APKs cap at 65535 zip entries. Large trees go in as one archive and the
    # Java host expands them on first launch.
    command -v zip >/dev/null 2>&1 || fail "zip is required to package extensions/assets."
    (cd -- "$VSCODE_SRC_DIR/extensions" && zip -qr "$ASSETS_DIR/extensions.zip" .) \
        || fail "could not zip extensions"
    # A small theme subset is extracted synchronously on first launch: the
    # workbench cannot open a window without a color theme.
    (cd -- "$VSCODE_SRC_DIR/extensions" && zip -qr "$ASSETS_DIR/themes.zip" theme-*) \
        || echo "  no theme extensions to stage"
    # Codicons are needed before the first frame to draw the UI icons.
    (cd -- "$VSCODE_SRC_DIR/node_modules" && zip -qr "$ASSETS_DIR/codicons.zip" @vscode/codicons) \
        || echo "  no codicons to stage"
    # The webview host page lives at src/vs/workbench/contrib/webview/browser/pre
    # in the VS Code checkout and is read from that relative path under the app
    # root. It is three small files, so it ships unpacked as assets and the
    # Java host copies it into the app root on every launch (existing installs
    # already have the extraction marker).
    local webview_pre="$VSCODE_SRC_DIR/src/vs/workbench/contrib/webview/browser/pre"
    if [[ -d "$webview_pre" ]]; then
        mkdir -p -- "$ASSETS_DIR/webview-pre"
        cp -f -- "$webview_pre"/* "$ASSETS_DIR/webview-pre/" \
            || fail "could not stage the webview host page"
    else
        say "  WARNING: $webview_pre missing; webview panels will show the host-page-not-found page."
    fi
    # The extension-host bundle as one archive: 14k small files as APK
    # entries slowed packaging and made first-launch extraction fragile.
    (cd -- "$EXTHOST_DIR" && zip -qr "$ASSETS_DIR/exthost.zip" . -x 'node_modules/*') \
        || echo "  no extension-host bundle to stage"
    cp -f -- "$VSCODE_SRC_DIR/product.json" "$ASSETS_DIR/product.json"
    if [[ -f "$VSCODE_SRC_DIR/package.json" ]]; then
        cp -f -- "$VSCODE_SRC_DIR/package.json" "$ASSETS_DIR/package.json"
    else
        say "  WARNING: $VSCODE_SRC_DIR/package.json missing; product version fallback will use the port overlay."
    fi

    if [[ "$STAGE_NODE_MODULES" == "1" ]]; then
        local modules_src=""
        if [[ -e "$EXTHOST_DIR/node_modules" ]]; then
            modules_src="$EXTHOST_DIR/node_modules"
        elif [[ -e "$VSCODE_SRC_DIR/node_modules" ]]; then
            modules_src="$VSCODE_SRC_DIR/node_modules"
        fi
        [[ -n "$modules_src" ]] \
            || fail "no node_modules found at $EXTHOST_DIR/node_modules or $VSCODE_SRC_DIR/node_modules. The exthost build links VS Code's node_modules there; set RSCODE_STAGE_NODE_MODULES=0 to stage assets without it."
        stage_node_modules_zip "$modules_src"
    else
        say "  RSCODE_STAGE_NODE_MODULES=0: skipping node_modules (the exthost will not resolve its packages)."
    fi
    # A stale archive from a run with modules enabled must not survive a run
    # with them disabled.
    if [[ "$STAGE_NODE_MODULES" != "1" ]]; then
        rm -f -- "$ASSETS_DIR/node_modules.zip"
    fi
}

if [[ "$DRY_RUN" == "true" ]]; then
    say "DRY RUN: printing the copies only; nothing will be created, removed or overwritten."
    say "  NODE_SRC_DIR=$NODE_SRC_DIR JNI_LIBS_DIR=$JNI_LIBS_DIR ASSETS_DIR=$ASSETS_DIR"
    say "  EXTHOST_DIR=$EXTHOST_DIR VSCODE_SRC_DIR=$VSCODE_SRC_DIR"
fi

if [[ "$SKIP_NODE" != "true" ]]; then
    stage_node
fi
if [[ "$SKIP_GIT" != "true" ]]; then
    if [[ -f "$ROOT/tools/stage-git-android.sh" ]]; then
        if [[ "$DRY_RUN" == "true" ]]; then
            bash "$ROOT/tools/stage-git-android.sh" --dry-run \
                || fail "could not stage git (dry-run)"
        else
            bash "$ROOT/tools/stage-git-android.sh" \
                || fail "could not stage git; see GIT-ANDROID.md for manual drop-in."
        fi
    else
        say "  NOTE: tools/stage-git-android.sh not found; skipping git staging."
    fi
fi
if [[ "$SKIP_ASSETS" != "true" ]]; then
    stage_assets
fi

say "Staged. Next: package with Gradle (bash build.sh / build-debug.sh once the harness calls this script)."
