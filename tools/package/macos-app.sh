#!/usr/bin/env bash
# Builds Seventy3 Lite for macOS (Apple silicon and Intel in one app) and the
# s73 tool, on a Mac:
#
#   tools/package/macos-app.sh [out-dir]
#
# Writes <out-dir>/Seventy3-Lite-macOS.zip (the app, ad-hoc signed: on first
# start macOS asks to confirm it in System Settings > Privacy & Security >
# Open Anyway) and <out-dir>/s73-macos. Default out-dir: dist.
set -euo pipefail
cd "$(dirname "$0")/../.."
OUT="${1:-dist}"
VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
# The oldest macOS supported (Info.plist says the same), for the C and Rust
# code alike.
export MACOSX_DEPLOYMENT_TARGET=11.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
for T in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --release --locked -p seventy3-lite -p s73-cli --target "$T"
done
mkdir -p "$OUT"
WORK=$(mktemp -d)
APP="$WORK/Seventy3 Lite.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/seventy3-lite" \
  target/aarch64-apple-darwin/release/seventy3-lite target/x86_64-apple-darwin/release/seventy3-lite
lipo -create -output "$OUT/s73-macos" \
  target/aarch64-apple-darwin/release/s73 target/x86_64-apple-darwin/release/s73

ICONSET="$WORK/seventy3-lite.iconset"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  cp "apps/seventy3-lite/assets/icon/seventy3-lite-$s.png" "$ICONSET/icon_${s}x${s}.png"
  cp "apps/seventy3-lite/assets/icon/seventy3-lite-$((s * 2)).png" "$ICONSET/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/seventy3-lite.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Seventy3 Lite</string>
  <key>CFBundleDisplayName</key><string>Seventy3 Lite</string>
  <key>CFBundleIdentifier</key><string>io.github.seventy3.lite</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleExecutable</key><string>seventy3-lite</string>
  <key>CFBundleIconFile</key><string>seventy3-lite</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Seventy3 Lite listens to your radio's receive audio from the sound card to reduce its noise.</string>
</dict>
</plist>
PLIST
# Ad-hoc signature: no paid certificate (docs/adr/0008).
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"
ditto -c -k --keepParent "$APP" "$OUT/Seventy3-Lite-macOS.zip"
echo "wrote $OUT/Seventy3-Lite-macOS.zip and $OUT/s73-macos"
