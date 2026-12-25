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
scripts/bundle-mac.sh target/release/chat "$app"
codesign --force --sign - "$app"

mkdir -p "$(dirname "$dest")"
rm -rf "$dest"
mv "$app" "$dest"
# Tell macOS the app changed, so it doesn't keep showing an old icon.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$dest"
echo "Installed $dest"
