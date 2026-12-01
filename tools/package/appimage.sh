#!/usr/bin/env bash
# Packages Seventy3 Lite for Linux as an AppImage, from an existing release
# build (cargo build --release -p seventy3-lite):
#
#   tools/package/appimage.sh [out-dir]
#
# Writes <out-dir>/Seventy3-Lite-x86_64.AppImage (default out-dir: dist).
# Downloads appimagetool unless APPIMAGETOOL points at one. Build on the
# oldest distribution you want to support (glibc is linked dynamically).
set -euo pipefail
cd "$(dirname "$0")/../.."
OUT="${1:-dist}"
BIN=target/release/seventy3-lite
[ -x "$BIN" ] || { echo "build first: cargo build --release -p seventy3-lite" >&2; exit 1; }

WORK=$(mktemp -d)
APPDIR="$WORK/Seventy3-Lite.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/icons/hicolor/256x256/apps"
cp "$BIN" "$APPDIR/usr/bin/"
cp apps/seventy3-lite/assets/icon/seventy3-lite-256.png "$APPDIR/usr/share/icons/hicolor/256x256/apps/seventy3-lite.png"
cp apps/seventy3-lite/assets/icon/seventy3-lite-256.png "$APPDIR/seventy3-lite.png"
cat > "$APPDIR/seventy3-lite.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Seventy3 Lite
Comment=Noise reduction for any radio's receive audio
Exec=seventy3-lite
Icon=seventy3-lite
Categories=AudioVideo;Audio;HamRadio;
Terminal=false
DESKTOP
cp "$APPDIR/seventy3-lite.desktop" "$APPDIR/usr/share/applications/"
cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/seventy3-lite" "$@"
APPRUN
chmod +x "$APPDIR/AppRun"

TOOL="${APPIMAGETOOL:-}"
if [ -z "$TOOL" ]; then
  TOOL="$WORK/appimagetool"
  curl -fsSL --retry 3 -o "$TOOL" \
    https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x "$TOOL"
fi
mkdir -p "$OUT"
# --appimage-extract-and-run: no FUSE needed (CI runners don't have it).
ARCH=x86_64 "$TOOL" --appimage-extract-and-run --no-appstream "$APPDIR" "$OUT/Seventy3-Lite-x86_64.AppImage"
echo "wrote $OUT/Seventy3-Lite-x86_64.AppImage"
