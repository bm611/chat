#!/bin/bash
# Set up image generation: a private Python with the packages worker/worker.py
# needs, about 1.1 GB. Models are downloaded later, from inside the app.
# Usage: scripts/setup-images.sh
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname -sm)" != "Darwin arm64" ]]; then
    echo "Image generation needs a Mac with Apple Silicon." >&2
    exit 1
fi
command -v uv >/dev/null || {
    echo "Install uv first: https://docs.astral.sh/uv/" >&2
    exit 1
}

# Where src/images.rs looks for it.
runtime="${CHAT_IMAGE_RUNTIME:-$HOME/Library/Application Support/chat/image-runtime}"
lock="$(shasum -a 256 worker/requirements.lock | cut -d ' ' -f 1)"
if [[ -x "$runtime/bin/python3.12" && "$(cat "$runtime/.lock-hash" 2>/dev/null)" == "$lock" ]]; then
    echo "Image generation is already set up."
    exit 0
fi

if [[ ! -x "$runtime/bin/python3.12" ]]; then
    # A copy of its own, so other tools can't change or remove it.
    downloads="$(mktemp -d)"
    trap 'rm -rf "$downloads"' EXIT
    UV_PYTHON_INSTALL_DIR="$downloads" uv python install --no-bin 3.12.13
    mkdir -p "$runtime"
    ditto "$downloads/cpython-3.12.13-macos-aarch64-none" "$runtime"
fi
uv pip sync --python "$runtime/bin/python3.12" --break-system-packages worker/requirements.lock
printf '%s' "$lock" > "$runtime/.lock-hash"
echo "Image generation is set up. Pick an image model in the app's model menu."
