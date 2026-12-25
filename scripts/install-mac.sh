#!/bin/bash
# Build Chat.app and install it, so Spotlight and Launchpad can open it.
# Usage: scripts/install-mac.sh [folder]   (default: ~/Applications)
set -euo pipefail
cd "$(dirname "$0")/.."

id="local.chat.ollama"
dest="${1:-$HOME/Applications}/Chat.app"
if [[ -e "$dest" ]] && ! grep -qs "$id" "$dest/Contents/Info.plist"; then
    echo "$dest is a different app; not replacing it." >&2
    exit 1
fi

cargo build --release

app="target/Chat.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/chat "$app/Contents/MacOS/chat"
cp assets/icon.icns "$app/Contents/Resources/icon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Chat</string>
    <key>CFBundleIdentifier</key><string>$id</string>
    <key>CFBundleExecutable</key><string>chat</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$app"

mkdir -p "$(dirname "$dest")"
rm -rf "$dest"
mv "$app" "$dest"
# Tell macOS the app changed, so it doesn't keep showing an old icon.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$dest"
echo "Installed $dest"
