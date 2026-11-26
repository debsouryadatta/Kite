#!/bin/zsh
# Build Kite (dist/Kite.app). Usage: scripts/bundle.sh [debug|release] [--install]
#   --install  copy it to /Applications and open it from there
set -euo pipefail
cd "$(dirname "$0")/.."
PROFILE=release; [[ "${1:-}" == "debug" ]] && PROFILE=debug
source "$HOME/.cargo/env"
if [[ "$PROFILE" == "release" ]]; then cargo build --release -p kite; BIN=target/release/Kite; else cargo build -p kite; BIN=target/debug/Kite; fi

APP=dist/Kite.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/Kite"

# Kite skill playbooks (Codex skills root) and the Chrome extension ("Load unpacked" from here).
cp -R app/skills "$APP/Contents/Resources/skills"
cp -R browser/extension "$APP/Contents/Resources/browser-extension"

# Icon (.icns from the 512px PNG).
ICONSET=$(mktemp -d)/AppIcon.iconset
mkdir -p "$ICONSET"
for s in 16 32 64 128 256 512; do
  sips -z $s $s app/icons/icon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  d=$((s*2)); [[ $d -le 1024 ]] && sips -z $d $d app/icons/icon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Kite</string>
  <key>CFBundleDisplayName</key><string>Kite</string>
  <key>CFBundleIdentifier</key><string>dev.kite.app</string>
  <key>CFBundleExecutable</key><string>Kite</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>$(date +%Y%m%d%H%M)</string>
  <key>LSMinimumSystemVersion</key><string>14.2</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Kite listens while you hold the push-to-talk keys.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>Kite turns your speech into text on this Mac.</string>
  <key>NSAudioCaptureUsageDescription</key><string>Kite plays and records voice for live conversations.</string>
  <key>NSAppleEventsUsageDescription</key><string>Kite uses Apple Events to control apps like Music, Notes and Reminders when you ask.</string>
</dict>
</plist>
PLIST

IDENTITY="Kite dev"
if security find-identity -p codesigning | grep -q "\"$IDENTITY\""; then
  codesign --force --deep --sign "$IDENTITY" "$APP"
  echo "signed with '$IDENTITY' (permissions survive rebuilds)"
else
  codesign --force --deep --sign - "$APP"
  echo "ad-hoc signed (macOS may ask for permissions again after each rebuild; run scripts/make-dev-cert.sh once to fix)"
fi
echo "built $APP"

if [[ " $* " == *" --install "* ]]; then
  pkill -x Kite 2>/dev/null || true
  sleep 1
  rm -rf /Applications/Kite.app
  cp -R "$APP" /Applications/Kite.app
  echo "installed /Applications/Kite.app"
  open /Applications/Kite.app
fi
