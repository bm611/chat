# Chat

A small desktop app for chatting with local [Ollama](https://ollama.com) models
and making images, built with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com).

## Run

Start Ollama with at least one model installed (`ollama pull llama3.2`), then:

```sh
cargo run --release
```

`rust-toolchain.toml` pins the Rust version GPUI needs; rustup installs it on
the first build.

To install it as a Mac app that Spotlight can find, run
`scripts/install-mac.sh`. Run it again after changing the code.

A chat is named after its first message until a reply finishes, when the chat's
model is asked for a shorter title.

Models that can use tools can also search the web, through
[Exa](https://exa.ai). Set `EXA_API_KEY` to turn it on. The model decides when to
search, and its search queries are sent to Exa; without a key nothing leaves
your Ollama host.

## Images

On a Mac with Apple Silicon, the model menu can also list image models. Set that
up once, with [uv](https://docs.astral.sh/uv/) installed:

```sh
scripts/setup-images.sh
```

It installs a private Python runtime of about 1.1 GB in
`~/Library/Application Support/chat/image-runtime`. The models are downloaded
from Hugging Face when you ask for them in the app: FLUX.2 Klein (4.6 GB) or
Z-Image Turbo (5.9 GB). If [OpenPixel](https://github.com/bm611/openpixel) has
been used on the Mac, its models are shared rather than downloaded again.

Pick an image model and describe a picture. With FLUX.2 Klein, the next prompt
changes that picture; switch off **Edit last image** to start a new one. The
image model leaves memory two minutes after its last use, or when a text model
is asked something. Deleting a chat deletes its images.

## Keys

| Key         | Action                          |
| ----------- | ------------------------------- |
| Enter       | Send                            |
| Shift+Enter | New line                        |
| Cmd/Ctrl+N  | New chat                        |
| Cmd/Ctrl+K  | Search chats                    |
| Cmd/Ctrl+B  | Toggle sidebar                  |
| Cmd/Ctrl+,  | Settings                        |
| Esc         | Stop generating                 |
| Cmd/Ctrl+Q  | Quit                            |

## Settings

- `OLLAMA_HOST`: where Ollama listens, `127.0.0.1:11434` by default. Plain HTTP only.
- `EXA_API_KEY`: the key for web search. Exporting it from your shell's startup
  file is enough, even when the app is opened from Spotlight.
- `CHAT_IMAGE_RUNTIME`: where `scripts/setup-images.sh` puts the Python runtime.
- `CHAT_DATA_DIR`: where chats are kept, one JSON file each, with their images
  in the `images` folder. On macOS the
  default is `~/Library/Application Support/chat/conversations`.

## Code

- `src/app.rs`: the window and its state
- `src/markdown.rs`: how replies and code blocks are drawn
- `src/widgets.rs`: the logo, chips and buttons
- `src/theme.rs`, `assets/theme-*.json`: fonts, and the light and dark colours
  the app switches between with the system
- `src/ollama.rs`: the Ollama client
- `src/web.rs`: web search
- `src/images.rs`: runs the image worker
- `worker/`: the image worker, a copy of OpenPixel's with its model catalog
- `src/store.rs`: chat history on disk

Run the tests with `cargo test`, and the worker's with
`python3 -m unittest test_worker` in `worker/`.

## Fonts

The app bundles Google Sans Flex and Google Sans Code, cut down to fixed
weights, and Faculty Glyphic for headings. All are under the SIL Open Font License; see `assets/fonts`.
