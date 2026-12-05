#!/usr/bin/env bash
set -euo pipefail

VERSION="${1:-0.1.0}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
DIST_DIR="$REPO_ROOT/dist/macos"
APP_DIR="$DIST_DIR/Aether-OS.app"

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cd "$REPO_ROOT"
cargo build --release -p aether-desktop -p aether-engine --bin aether-desktop --bin aether-cli

cp "$REPO_ROOT/target/release/aether-desktop" "$APP_DIR/Contents/MacOS/aether-desktop"
cp "$REPO_ROOT/target/release/aether-cli" "$APP_DIR/Contents/MacOS/aether-cli"
cp "$SCRIPT_DIR/Info.plist" "$APP_DIR/Contents/Info.plist"

if [[ -n "${APPLE_CODESIGN_IDENTITY:-}" ]]; then
  codesign --force --deep --options runtime --sign "$APPLE_CODESIGN_IDENTITY" "$APP_DIR"
fi

DMG_PATH="$DIST_DIR/Aether-OS-$VERSION-universal.dmg"
hdiutil create -volname "Aether-OS" -srcfolder "$APP_DIR" -ov -format UDZO "$DMG_PATH"

if [[ -n "${APPLE_NOTARY_PROFILE:-}" ]]; then
  xcrun notarytool submit "$DMG_PATH" --keychain-profile "$APPLE_NOTARY_PROFILE" --wait
  xcrun stapler staple "$DMG_PATH"
fi

shasum -a 256 "$DMG_PATH" > "$DMG_PATH.sha256"
echo "Built macOS DMG: $DMG_PATH"
