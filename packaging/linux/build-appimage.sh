#!/usr/bin/env bash
set -euo pipefail

VERSION="${1:-0.1.0}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
DIST_DIR="$REPO_ROOT/dist/linux"
APPDIR="$DIST_DIR/Aether-OS.AppDir"
DEBDIR="$DIST_DIR/deb-pkg"

rm -rf "$APPDIR" "$DEBDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications"
mkdir -p "$DEBDIR/DEBIAN" "$DEBDIR/usr/bin" "$DEBDIR/usr/share/applications"

cd "$REPO_ROOT"
cargo build --release -p aether-desktop -p aether-engine --bin aether-desktop --bin aether-cli

install -m 755 "$REPO_ROOT/target/release/aether-desktop" "$APPDIR/usr/bin/aether-desktop"
install -m 755 "$REPO_ROOT/target/release/aether-cli" "$APPDIR/usr/bin/aether-cli"
cp "$SCRIPT_DIR/aether-os.desktop" "$APPDIR/aether-os.desktop"
cp "$SCRIPT_DIR/aether-os.desktop" "$APPDIR/usr/share/applications/aether-os.desktop"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/aether-desktop" "$@"
EOF
chmod +x "$APPDIR/AppRun"

if command -v appimagetool >/dev/null 2>&1; then
  OUT_APPIMAGE="$DIST_DIR/Aether-OS-$VERSION-x86_64.AppImage"
  ARCH=x86_64 appimagetool "$APPDIR" "$OUT_APPIMAGE"
  sha256sum "$OUT_APPIMAGE" > "$OUT_APPIMAGE.sha256"
  echo "Built AppImage: $OUT_APPIMAGE"
fi

if command -v dpkg-deb >/dev/null 2>&1; then
  install -m 755 "$REPO_ROOT/target/release/aether-desktop" "$DEBDIR/usr/bin/aether-desktop"
  install -m 755 "$REPO_ROOT/target/release/aether-cli" "$DEBDIR/usr/bin/aether-cli"
  cp "$SCRIPT_DIR/aether-os.desktop" "$DEBDIR/usr/share/applications/aether-os.desktop"
  sed "s/^Version: .*/Version: $VERSION/" "$SCRIPT_DIR/control" > "$DEBDIR/DEBIAN/control"
  OUT_DEB="$DIST_DIR/aether-os_${VERSION}_amd64.deb"
  dpkg-deb --build "$DEBDIR" "$OUT_DEB"
  sha256sum "$OUT_DEB" > "$OUT_DEB.sha256"
  echo "Built Debian package: $OUT_DEB"
fi
