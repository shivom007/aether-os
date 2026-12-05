#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
ANDROID_DIR="$REPO_ROOT/apps/android"
OUT_DIR="$REPO_ROOT/dist/android"
mkdir -p "$OUT_DIR"

cd "$ANDROID_DIR"
./gradlew :app:testDebugUnitTest :app:assembleRelease --no-daemon

APK_DIR="$ANDROID_DIR/app/build/outputs/apk/release"
for apk in "$APK_DIR"/*.apk; do
  [ -e "$apk" ] || continue
  name="$(basename "$apk")"
  cp -f "$apk" "$OUT_DIR/$name"
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$OUT_DIR" && sha256sum "$name" > "$name.sha256")
  elif command -v shasum >/dev/null 2>&1; then
    (cd "$OUT_DIR" && shasum -a 256 "$name" > "$name.sha256")
  fi
done
echo "Android release artifacts copied to $OUT_DIR"
