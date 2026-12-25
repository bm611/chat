# Chat

A small desktop app for chatting with local [Ollama](https://ollama.com) models,
built with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com).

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
- `CHAT_DATA_DIR`: where chats are kept, one JSON file each. On macOS the
  default is `~/Library/Application Support/chat/conversations`.

## Code

- `src/app.rs`: the window and its state
- `src/markdown.rs`: how replies and code blocks are drawn
- `src/theme.rs`, `assets/theme-*.json`: fonts, and the light and dark colours
  the app switches between with the system
- `src/ollama.rs`: the Ollama client
- `src/web.rs`: web search
- `src/store.rs`: chat history on disk

Run the tests with `cargo test`.

## Fonts

The app bundles Google Sans and Google Sans Code, cut down to fixed weights.
Both are under the SIL Open Font License; see `assets/fonts`.
