#!/usr/bin/env bash
# Toolchain verification and Android SDK/NDK discovery.
# Sourced by lib/build-common.sh; functions only, nothing runs on source.
# In dry-run mode every check degrades to a warning plus the would-be
# bootstrap command, so `-dry-run` works on a machine without the SDK.

command -v fail >/dev/null 2>&1 || fail() { echo "ERROR: $*" >&2; exit 1; }
command -v say >/dev/null 2>&1 || say() { echo "==> $*"; }

TARGET="${TARGET:-aarch64-linux-android}"
ANDROID_ABI="${ANDROID_ABI:-arm64-v8a}"
TARGET_SDK="${RSCODE_TARGET_SDK:-35}"        # Android API level
NDK_VERSION="${RSCODE_NDK_VERSION:-27.2.12479018}"

require_cmd() {
    local name="$1" hint="$2"
    if command -v "$name" >/dev/null 2>&1; then
        echo "  ok: $name ($(command -v "$name"))"
        return 0
    fi
    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        echo "  WARNING(dry-run): $name not found ($hint)"
        return 0
    fi
    fail "$name is required but not found in PATH. $hint"
}

# First existing SDK carrying platform android-$TARGET_SDK, else empty.
find_android_sdk() {
    local dir
    local candidates=("${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}"
        "$HOME/Android/Sdk" "$HOME/Android/sdk" "/opt/android-sdk" "$ROOT/android-sdk")
    shopt -s nullglob
    for dir in /mnt/c/Users/*/AppData/Local/Android/Sdk; do
        candidates+=("$dir")   # Windows-installed SDK, seen from WSL
    done
    for dir in "${candidates[@]}"; do
        if [[ -n "$dir" && -d "$dir/platforms/android-$TARGET_SDK" ]]; then
            printf '%s' "$dir"
            return 0
        fi
    done
    return 1
}

# First usable NDK under the SDK (or ANDROID_NDK_HOME), else empty.
find_android_ndk() {
    local sdk="$1" dir
    shopt -s nullglob
    for dir in "${ANDROID_NDK_HOME:-}" "${ANDROID_NDK_ROOT:-}" \
               "$sdk/ndk/$NDK_VERSION" "$sdk"/ndk/*; do
        if [[ -n "$dir" && -d "$dir/toolchains/llvm/prebuilt" ]]; then
            printf '%s' "$dir"
            return 0
        fi
    done
    return 1
}

init_toolchain() {
    # Non-interactive WSL shells often miss ~/.cargo/bin; pick cargo up there.
    if [[ -x "$HOME/.cargo/bin/cargo" ]]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
    # bun's installer puts it here; non-interactive WSL shells miss it.
    if [[ -x "$HOME/.bun/bin/bun" ]]; then
        export PATH="$HOME/.bun/bin:$PATH"
    fi
    # Node (with corepack) and pnpm's standalone install; same reason.
    if [[ -x /opt/node/bin/node ]]; then
        export PATH="/opt/node/bin:$PATH"
    fi
    if [[ -x "$HOME/.local/share/pnpm/pnpm" ]]; then
        export PATH="$HOME/.local/share/pnpm:$PATH"
    fi
    # zig ships as a plain directory here (CI adds it to GITHUB_PATH).
    if [[ -d /opt/zig ]]; then
        export PATH="/opt/zig:$PATH"
    fi

    require_cmd git "Install git (WSL: sudo apt install git)."
    require_cmd python3 "Install Python 3 (WSL: sudo apt install python3)."
    require_cmd cargo "Install Rust via rustup: https://rustup.rs"
    require_cmd rustup "Install Rust via rustup: https://rustup.rs"
    require_cmd java "Install a JDK 17+ and put java on PATH."
    # Gradle needs a JDK with javac, not just a JRE.
    if [[ -z "${JAVA_HOME:-}" && -x /usr/lib/jvm/java-21-openjdk-amd64/bin/javac ]]; then
        export JAVA_HOME=/usr/lib/jvm/java-21-openjdk-amd64
    fi

    # cargo-ndk: verify, and bootstrap only on a real run.
    if cargo ndk --version >/dev/null 2>&1; then
        echo "  ok: cargo-ndk ($(cargo ndk --version 2>/dev/null | head -n 1))"
    elif [[ "${DRY_RUN:-false}" == "true" ]]; then
        echo "+ cargo install cargo-ndk --locked   # would bootstrap cargo-ndk (dry-run: not run)"
    else
        echo "  cargo-ndk not found; installing it..."
        cargo install cargo-ndk --locked \
            || fail "could not install cargo-ndk. Install it manually: cargo install cargo-ndk --locked"
        cargo ndk --version >/dev/null 2>&1 \
            || fail "cargo-ndk is still not working after install. Try: cargo install cargo-ndk --locked"
    fi

    # Rust Android target (one-time, small; same dry-run treatment).
    if command -v rustup >/dev/null 2>&1; then
        if rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
            echo "  ok: rust target $TARGET"
        elif [[ "${DRY_RUN:-false}" == "true" ]]; then
            echo "+ rustup target add $TARGET   # would add the Rust target (dry-run: not run)"
        else
            echo "  adding Rust target $TARGET..."
            rustup target add "$TARGET" \
                || fail "could not add Rust target $TARGET. Run: rustup target add $TARGET"
        fi
    fi

    SDK_DIR="$(find_android_sdk || true)"
    if [[ -z "$SDK_DIR" ]]; then
        if [[ "${DRY_RUN:-false}" == "true" ]]; then
            echo "  WARNING(dry-run): no Android SDK with platforms/android-$TARGET_SDK found"
            echo "    searched: ANDROID_HOME, ANDROID_SDK_ROOT, ~/Android/Sdk, /opt/android-sdk,"
            echo "              \$ROOT/android-sdk, /mnt/c/Users/*/AppData/Local/Android/Sdk"
            echo "    set ANDROID_HOME to an SDK that contains platforms/android-$TARGET_SDK"
        else
            fail "no Android SDK with platforms/android-$TARGET_SDK found. Set ANDROID_HOME to an SDK containing it (install with sdkmanager: \"platforms;android-$TARGET_SDK\" \"platform-tools\" \"ndk;$NDK_VERSION\")."
        fi
    else
        export ANDROID_HOME="$SDK_DIR" ANDROID_SDK_ROOT="$SDK_DIR"
        echo "  ok: ANDROID_HOME=$SDK_DIR (platforms/android-$TARGET_SDK)"
        export PATH="$SDK_DIR/platform-tools:$PATH"

        NDK_DIR="$(find_android_ndk "$SDK_DIR" || true)"
        if [[ -z "$NDK_DIR" ]]; then
            if [[ "${DRY_RUN:-false}" == "true" ]]; then
                echo "  WARNING(dry-run): no NDK found under $SDK_DIR/ndk (wanted version $NDK_VERSION)"
                echo "    install with: sdkmanager \"ndk;$NDK_VERSION\""
            else
                fail "no Android NDK found under $SDK_DIR/ndk. Install it with: sdkmanager \"ndk;$NDK_VERSION\" (or set ANDROID_NDK_HOME)."
            fi
        else
            export ANDROID_NDK_HOME="$NDK_DIR" ANDROID_NDK_ROOT="$NDK_DIR"
            echo "  ok: NDK=$NDK_DIR (requested version $NDK_VERSION)"
        fi
    fi

    # adb may be a native binary or the SDK's adb[.exe] (Windows SDK under WSL).
    if command -v adb >/dev/null 2>&1; then
        echo "  ok: adb ($(command -v adb))"
    elif [[ -n "${SDK_DIR:-}" && ( -x "$SDK_DIR/platform-tools/adb" || -x "$SDK_DIR/platform-tools/adb.exe" ) ]]; then
        echo "  ok: adb ($(ls "$SDK_DIR"/platform-tools/adb* 2>/dev/null | head -n 1))"
    elif [[ "${DRY_RUN:-false}" == "true" ]]; then
        echo "  WARNING(dry-run): adb not found (expected on PATH or in \$ANDROID_HOME/platform-tools)"
    else
        fail "adb is required but not found. Install platform-tools (sdkmanager \"platform-tools\") or set ANDROID_HOME."
    fi

    # Bun only builds the extension host, so it is required unless skipped.
    # Node + pnpm (and pnpm dependencies) are only needed to prepare the
    # VS Code checkout for that same build.
    if [[ "${SKIP_EXTHOST:-false}" != "true" ]]; then
        require_cmd node "Install Node.js 24 (https://nodejs.org) or pass -skip-exthost."
        require_cmd pnpm "Enable pnpm (corepack enable) or install it: https://pnpm.io"
        require_cmd bun "Install Bun (https://bun.sh) or pass -skip-exthost."
    else
        echo "  ok: -skip-exthost set; node, pnpm and bun not required"
    fi

    # Best-effort API-level hints for cargo-ndk (ignored if unsupported).
    export ANDROID_PLATFORM="android-$TARGET_SDK"
    export CARGO_NDK_ANDROID_PLATFORM="$TARGET_SDK"

    echo "  TARGET=$TARGET TARGET_SDK=$TARGET_SDK API_LEVEL=$TARGET_SDK NDK_VERSION=$NDK_VERSION ANDROID_ABI=$ANDROID_ABI"
    echo "  ANDROID_HOME=${ANDROID_HOME:-<unset>} ANDROID_NDK_HOME=${ANDROID_NDK_HOME:-<unset>}"
}
