#!/bin/bash
# Build Chat-<version>.dmg for others to download, for Macs with Apple Silicon.
# It isn't notarized, so macOS asks before it opens the app the first time.
# Usage: scripts/release-mac.sh
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname -sm)" != "Darwin arm64" ]]; then
    echo "Releases are built on a Mac with Apple Silicon." >&2
    exit 1
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
dist="target/dist"
dmg="$dist/Chat-$version.dmg"

# Panic messages hold source paths, which would give away who built it. Its own
# target folder keeps these flags from rebuilding everything for `cargo run`.
export RUSTFLAGS="--remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/chat"
CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --release --locked --target-dir "$dist/build"
binary="$dist/build/release/chat"
if LC_ALL=C grep -qaF "$HOME" "$binary"; then
    echo "The binary still has paths from $HOME in it." >&2
    exit 1
fi

stage="$dist/stage"
rm -rf "$stage" "$dmg"
mkdir -p "$stage"
scripts/bundle-mac.sh "$binary" "$stage/Chat.app"
licenses="$stage/Chat.app/Contents/Resources/Licenses"
mkdir -p "$licenses"
cp LICENSE "$licenses/Chat.txt"
cp assets/fonts/OFL-*.txt assets/fonts/TRADEMARKS.md "$licenses/"
cp assets/pele/LICENSE "$licenses/Pele.txt"
python3 scripts/licenses.py > "$licenses/Dependencies.txt"
codesign --force --sign - "$stage/Chat.app"
codesign --verify --strict "$stage/Chat.app"

# What to drag the app onto.
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -volname Chat -srcfolder "$stage" -format UDZO "$dmg"
rm -rf "$stage"
(cd "$dist" && shasum -a 256 "Chat-$version.dmg")
echo "Built $dmg"
