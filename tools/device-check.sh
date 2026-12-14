#!/usr/bin/env bash
# Install the newest APK on the connected device, launch it and capture a log.
# Usage: bash tools/device-check.sh [apk-path] [seconds]
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
APK="${1:-$(ls -t "$ROOT"/output/*.apk 2>/dev/null | head -n1)}"
SECONDS="${2:-20}"

# The device is usually attached to Windows; WSL's own adb server cannot
# see USB. Prefer, in order: $ADB, a Windows adb.exe that sees a device,
# adb on PATH, the Android SDK's adb. No machine-specific path.
find_adb() {
    local candidate
    [[ -n "${ADB:-}" ]] && { printf '%s' "$ADB"; return 0; }
    local win_adb=()
    if command -v adb.exe >/dev/null 2>&1; then
        win_adb+=("$(command -v adb.exe)")
    fi
    for candidate in \
        /mnt/c/Users/*/AppData/Local/Android/Sdk/platform-tools/adb.exe \
        /mnt/c/Users/*/AppData/Local/Microsoft/WinGet/Packages/*PlatformTools*/platform-tools/adb.exe \
        "/mnt/c/Program Files/Android/platform-tools/adb.exe"; do
        [[ -x "$candidate" ]] && win_adb+=("$candidate")
    done
    for candidate in "${win_adb[@]+"${win_adb[@]}"}"; do
        if "$candidate" devices 2>/dev/null | grep -q 'device$'; then
            printf '%s' "$candidate"
            return 0
        fi
    done
    if command -v adb >/dev/null 2>&1; then
        command -v adb
        return 0
    fi
    for candidate in "${ANDROID_HOME:-}/platform-tools/adb" \
                     "${ANDROID_SDK_ROOT:-}/platform-tools/adb"; do
        [[ -n "${ANDROID_HOME:-}${ANDROID_SDK_ROOT:-}" && -x "$candidate" ]] \
            && { printf '%s' "$candidate"; return 0; }
    done
    printf 'adb'
}
ADB="$(find_adb)"

if [[ -z "$APK" || ! -f "$APK" ]]; then
  echo "no APK found; build one first" >&2
  exit 1
fi
if ! "$ADB" get-state >/dev/null 2>&1; then
  echo "no device connected" >&2
  exit 1
fi

LOG="$ROOT/logs/device-$(date +%Y%m%d-%H%M%S).log"
mkdir -p "$ROOT/logs"
echo "installing $APK with $ADB"
"$ADB" install -r "$APK"
"$ADB" logcat -c
echo "launching com.rscode.android/.GpuiActivity"
"$ADB" shell am start -n com.rscode.android/.GpuiActivity
echo "capturing log for ${SECONDS}s to $LOG"
timeout "$((SECONDS + 5))" "$ADB" logcat -v threadtime > "$LOG" || true
"$ADB" exec-out screencap -p > "${LOG%.log}.png" || true
echo "device check complete: $LOG"
