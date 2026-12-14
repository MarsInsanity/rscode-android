#!/usr/bin/env bash
# Assemble the APK from a WSL-native copy of the Gradle project. The real
# project lives on a Windows-mounted drive where Gradle's lock files and
# report directories fail; only the inputs (assets, jniLibs) are symlinked.
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
TASK="${1:-assembleDebug}"
VARIANT="${TASK#assemble}"
VARIANT="${VARIANT,,}"
WORK="${GRADLE_WORK_DIR:-$HOME/.cache/rscode-gradle-project}"

if [[ ! -f "$ROOT/android/gradlew" ]]; then
    echo "ERROR: android/gradlew not found" >&2
    exit 1
fi

SRC="$ROOT/android"
DST="$WORK/android"
mkdir -p "$DST/app/src/main"
cp -f "$SRC/gradlew" "$SRC/settings.gradle" "$SRC/build.gradle" "$SRC/gradle.properties" "$DST/"
mkdir -p "$DST/gradle/wrapper"
cp -f "$SRC/gradle/wrapper/gradle-wrapper.jar" "$SRC/gradle/wrapper/gradle-wrapper.properties" "$DST/gradle/wrapper/"
for d in java res; do
    rm -rf "$DST/app/src/main/$d"
    cp -a "$SRC/app/src/main/$d" "$DST/app/src/main/$d"
done
cp -f "$SRC/app/src/main/AndroidManifest.xml" "$DST/app/src/main/AndroidManifest.xml"
cp -f "$SRC/app/build.gradle" "$DST/app/build.gradle"

# Inputs are large and read-only to Gradle; symlinks keep one copy on disk.
ln -sfn "$SRC/app/src/main/assets" "$DST/app/src/main/assets"
ln -sfn "$ROOT/android/jniLibs" "$DST/jniLibs"

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
export JAVA_HOME="${JAVA_HOME:-/usr/lib/jvm/java-21-openjdk-amd64}"
cd "$DST"
bash ./gradlew "assemble$VARIANT" --no-daemon

APK_DIR="$DST/app/build/outputs/apk/$VARIANT"
APK="$(find "$APK_DIR" -maxdepth 1 -type f -name '*.apk' ! -name '*-unsigned.apk' | head -n1)"
[[ -n "$APK" ]] || { echo "ERROR: no APK under $APK_DIR" >&2; exit 1; }
mkdir -p "$ROOT/output"
cp -f "$APK" "$ROOT/output/rscode-$VARIANT.apk"
echo "APK: $ROOT/output/rscode-$VARIANT.apk"
