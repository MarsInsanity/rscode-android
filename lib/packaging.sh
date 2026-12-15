#!/usr/bin/env bash
# Packaging: extension host (Bun), Rust cdylib (cargo-ndk), APK (Gradle).
# cargo-ndk output goes to android/jniLibs/arm64-v8a/ as librscode_android.so.
# Signing: RSCODE_KEYSTORE (plus RSCODE_KEYSTORE_PASSWORD/RSCODE_KEY_ALIAS)
# when set; otherwise android/app/build.gradle's debug key signs.
# Sourced by lib/build-common.sh; functions only.

command -v fail >/dev/null 2>&1 || fail() { echo "ERROR: $*" >&2; exit 1; }

JNI_LIBS_DIR="$ROOT/android/jniLibs"
APK_OUT_DIR="$ROOT/output"

gradle_task() {
    if [[ "$MODE" == "release" ]]; then echo assembleRelease; else echo assembleDebug; fi
}

signing_note() {
    if [[ -n "${RSCODE_KEYSTORE:-}" ]]; then
        echo "  signing: RSCODE_KEYSTORE=$RSCODE_KEYSTORE (password/alias from RSCODE_KEYSTORE_PASSWORD / RSCODE_KEY_ALIAS)"
    else
        echo "  signing: RSCODE_KEYSTORE not set; Gradle debug key will sign (see android/app/build.gradle)"
    fi
}

build_exthost() {
    if [[ "${SKIP_EXTHOST:-false}" == "true" ]]; then
        echo "  -skip-exthost set; skipping bun port/tools/build-exthost"
        return 0
    fi
    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        echo "+ (cd source/rscode && bun port/tools/build-exthost)"
        return 0
    fi
    command -v bun >/dev/null 2>&1 \
        || fail "bun is required for the extension host. Install Bun or pass -skip-exthost."
    [[ -f "$SRC_DIR/port/tools/build-exthost" ]] \
        || fail "source/rscode/port/tools/build-exthost not found in the checkout; pass -skip-exthost to build without it."
    echo "  building the extension host with bun..."
    (cd "$SRC_DIR" && bun port/tools/build-exthost) \
        || fail "bun port/tools/build-exthost failed in source/rscode."
}

build_native_library() {
    local release_flag=""
    if [[ "$MODE" == "release" ]]; then release_flag="--release"; fi

    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        echo "+ (cd source/rscode/native && cargo ndk -t arm64-v8a -o android/jniLibs build $release_flag -p android_shell)"
        echo "  cargo-ndk output: android/jniLibs/arm64-v8a/librscode_android.so"
        return 0
    fi

    [[ -d "$SRC_DIR/native" ]] \
        || fail "source/rscode/native not found in the checkout; cannot run cargo-ndk."
    mkdir -p "$JNI_LIBS_DIR" "$APK_OUT_DIR"
    # Zig's cache needs Unix rename semantics; keep Cargo artifacts in WSL's
    # own filesystem rather than on a Windows-mounted drive.
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rscode-android-target}"
    echo "  building the Rust cdylib with cargo-ndk (arm64-v8a, API ${TARGET_SDK:-35})..."
    # The checkout pins its own Rust toolchain (native/rust-toolchain.toml).
    # A fresh runner installs it without the Android target, so add the
    # target to whichever toolchain that directory resolves to.
    if command -v rustup >/dev/null 2>&1; then
        (cd "$SRC_DIR/native" && rustup target add "$TARGET" >/dev/null 2>&1) \
            || echo "  WARNING: could not add the $TARGET target via rustup; assuming it is installed." >&2
    fi
    (cd "$SRC_DIR/native" && cargo ndk -t arm64-v8a -o "$JNI_LIBS_DIR" build $release_flag -p android_shell) \
        || fail "cargo ndk build failed (see output above)."

    local abi_dir="$JNI_LIBS_DIR/arm64-v8a"
    shopt -s nullglob
    local sos=("$abi_dir"/*.so) s
    [[ ${#sos[@]} -gt 0 ]] \
        || fail "cargo-ndk produced no .so under $abi_dir; cannot package the APK."
    if [[ ! -f "$abi_dir/librscode_android.so" ]]; then
        # Upstream's app crate may emit libapp.so; the APK needs this name.
        if [[ -f "$abi_dir/libapp.so" ]]; then
            mv -f "$abi_dir/libapp.so" "$abi_dir/librscode_android.so"
            echo "  renamed libapp.so -> librscode_android.so"
        elif [[ ${#sos[@]} -eq 1 ]]; then
            cp -f "${sos[0]}" "$abi_dir/librscode_android.so"
            echo "  copied $(basename -- "${sos[0]}") -> librscode_android.so"
        else
            for s in "${sos[@]}"; do echo "    found: $s" >&2; done
            fail "expected librscode_android.so (or a single libapp.so) under $abi_dir, found ${#sos[@]} .so files."
        fi
    fi
    echo "  ok: $abi_dir/librscode_android.so"
}

# Stage the aarch64 Node runtime and the VS Code/exthost assets that Gradle
# packages into the APK. Without this the app can open but extensions cannot run.
stage_android_runtime() {
    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        echo "+ bash tools/build-ptyrun-android.sh"
        echo "+ bash tools/stage-fastfetch-android.sh"
        if [[ "${SKIP_EXTHOST:-false}" != "true" ]]; then
            echo "+ bash tools/fetch-node-android.sh"
            echo "+ bash tools/stage-runtime.sh"
        else
            echo "  -skip-exthost: Node runtime and exthost assets not staged (extensions unavailable)."
        fi
        return 0
    fi
    if [[ -f "$ROOT/tools/build-ptyrun-android.sh" ]]; then
        echo "  building the terminal PTY helper..."
        bash "$ROOT/tools/build-ptyrun-android.sh" \
            || fail "could not build the PTY helper; see tools/build-ptyrun-android.sh."
    fi
    if [[ -f "$ROOT/tools/stage-fastfetch-android.sh" ]]; then
        echo "  staging fastfetch for the terminal..."
        bash "$ROOT/tools/stage-fastfetch-android.sh" \
            || fail "could not stage fastfetch; see tools/stage-fastfetch-android.sh."
    fi
    if [[ "${SKIP_EXTHOST:-false}" == "true" ]]; then
        echo "  -skip-exthost: Node runtime and exthost assets not staged (extensions unavailable)."
        return 0
    fi
    echo "  staging the Android Node runtime and exthost assets..."
    bash "$ROOT/tools/fetch-node-android.sh" \
        || fail "could not stage the Node runtime; see docs/EXTENSION-HOST.md for manual drop-in."
    bash "$ROOT/tools/stage-runtime.sh" \
        || fail "could not stage the exthost assets; see docs/EXTENSION-HOST.md."
}

package_apk() {
    local task variant
    task="$(gradle_task)"
    if [[ "$MODE" == "release" ]]; then variant="release"; else variant="debug"; fi

    if [[ "${DRY_RUN:-false}" == "true" ]]; then
        signing_note
        echo "+ bash tools/gradle-apk.sh $task"
        echo "+ APK: output/rscode-$variant.apk"
        echo "  APPNAME=$APPNAME PACKAGENAME=$PACKAGENAME (exported as RSCODE_APPNAME/RSCODE_PACKAGENAME for Gradle)"
        return 0
    fi

    [[ -f "$ROOT/android/gradlew" ]] \
        || fail "android/gradlew not found; the Gradle project is expected at android/."
    signing_note
    echo "  packaging with Gradle ($task) from a WSL-native project copy..."
    (cd "$ROOT" \
        && RSCODE_APPNAME="$APPNAME" RSCODE_PACKAGENAME="$PACKAGENAME" \
           bash tools/gradle-apk.sh "$task") \
        || fail "Gradle $task failed (see output above)."

    local built="$APK_OUT_DIR/rscode-$variant.apk"
    [[ -f "$built" ]] \
        || fail "Gradle reported success but no APK was found at $built."
    echo "  APK: $built"
}
