#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [ -n "${ATOCK_BIN_DIR:-}" ]; then
    BIN_DIR="$ATOCK_BIN_DIR"
elif [ -w "/opt/homebrew/bin" ]; then
    BIN_DIR="/opt/homebrew/bin"
elif [ -w "/usr/local/bin" ]; then
    BIN_DIR="/usr/local/bin"
else
    BIN_DIR="$HOME/.local/bin"
    mkdir -p "$BIN_DIR"
fi
APP_DIR="/Applications/AtockBar.app"
LAUNCH_DIR="$HOME/Library/LaunchAgents"
LOG_DIR="$HOME/.local/state/atock"

mkdir -p "$LOG_DIR" "$LAUNCH_DIR"

echo "==> Installing atock & atockd to $BIN_DIR"
install -m 755 "$ROOT/target/release/atock" "$BIN_DIR/atock"
install -m 755 "$ROOT/target/release/atockd" "$BIN_DIR/atockd"

echo "==> Packaging AtockBar.app"
APP_TARGET="$APP_DIR"
if [ ! -w "/Applications" ]; then
    APP_TARGET="$HOME/Applications/AtockBar.app"
fi
mkdir -p "$APP_TARGET/Contents/MacOS" "$APP_TARGET/Contents/Resources/logos/menubar" "$APP_TARGET/Contents/Resources/logos/states" "$APP_TARGET/Contents/Resources/logos/agents"
install -m 755 "$ROOT/macos/AtockBar/.build/release/AtockBar" "$APP_TARGET/Contents/MacOS/AtockBar"
cp "$ROOT/logos/menubar/"*.png "$APP_TARGET/Contents/Resources/logos/menubar/"
cp "$ROOT/logos/states/"*.png "$APP_TARGET/Contents/Resources/logos/states/"
cp "$ROOT/logos/agents/"*.png "$APP_TARGET/Contents/Resources/logos/agents/"

# Build native AppIcon.icns from logos/atock.png
ICONSET="$(mktemp -d)/AppIcon.iconset"
mkdir -p "$ICONSET"
for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$ROOT/logos/atock.png" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
    sz2=$((sz * 2))
    sips -z "$sz2" "$sz2" "$ROOT/logos/atock.png" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP_TARGET/Contents/Resources/AppIcon.icns"
rm -rf "$(dirname "$ICONSET")"

cat > "$APP_TARGET/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>AtockBar</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>dev.atock.bar</string>
    <key>CFBundleName</key>
    <string>AtockBar</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>LSUIElement</key>
    <true/>
</dict>
</plist>
PLIST

echo "==> Installing LaunchAgents"
cat > "$LAUNCH_DIR/dev.atock.atockd.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>dev.atock.atockd</string>
    <key>ProgramArguments</key>
    <array>
        <string>$BIN_DIR/atockd</string>
    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>PATH</key>
        <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:$HOME/.local/bin</string>
    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    <string>$LOG_DIR/atockd.stdout.log</string>
    <key>StandardErrorPath</key>
    <string>$LOG_DIR/atockd.stderr.log</string>
</dict>
</plist>
PLIST

cat > "$LAUNCH_DIR/dev.atock.bar.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>dev.atock.bar</string>
    <key>ProgramArguments</key>
    <array>
        <string>$APP_TARGET/Contents/MacOS/AtockBar</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
PLIST

UID_NUM="$(id -u)"
for svc in dev.atock.atockd dev.atock.bar; do
    if launchctl print "gui/$UID_NUM/$svc" >/dev/null 2>&1; then
        launchctl kickstart -k "gui/$UID_NUM/$svc"
    else
        launchctl bootstrap "gui/$UID_NUM" "$LAUNCH_DIR/$svc.plist"
    fi
done

echo "==> Done! Binaries in $BIN_DIR, menu bar app at $APP_TARGET"
