#!/usr/bin/env bash
# Builds Git-Mirror.app and a .dmg from an already built binary. Run on a Mac.
#   packaging/macos/bundle.sh <path-to-git-mirror-binary> <version> [output-dir]
set -euo pipefail

BIN="${1:?path to the built git-mirror binary}"
VERSION="${2:?version, e.g. 0.5.0}"
OUT="${3:-dist}"
ARCH="$(uname -m)"
APP="$OUT/Git-Mirror.app"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/git-mirror"
chmod +x "$APP/Contents/MacOS/git-mirror"

# App icon: build an .icns from the 256 px PNG
SET="$(mktemp -d)/git-mirror.iconset"
mkdir -p "$SET"
make_icon() { sips -z "$1" "$1" assets/icon.png --out "$SET/$2" >/dev/null; }
make_icon 16  icon_16x16.png
make_icon 32  icon_16x16@2x.png
make_icon 32  icon_32x32.png
make_icon 64  icon_32x32@2x.png
make_icon 128 icon_128x128.png
make_icon 256 icon_128x128@2x.png
make_icon 256 icon_256x256.png
iconutil -c icns "$SET" -o "$APP/Contents/Resources/git-mirror.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Git-Mirror</string>
  <key>CFBundleDisplayName</key><string>Git-Mirror</string>
  <key>CFBundleIdentifier</key><string>com.saad1430.git-mirror</string>
  <key>CFBundleExecutable</key><string>git-mirror</string>
  <key>CFBundleIconFile</key><string>git-mirror</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>Git-Mirror by Saad1430</string>
</dict>
</plist>
PLIST

# Ad-hoc signature: not a Developer ID, but Apple Silicon refuses completely unsigned apps
codesign --force --deep --sign - "$APP"

DMG="$OUT/Git-Mirror-${VERSION}-macos-${ARCH}.dmg"
rm -f "$DMG"
hdiutil create -volname "Git-Mirror" -srcfolder "$APP" -ov -format UDZO "$DMG"
echo "Created $DMG"
