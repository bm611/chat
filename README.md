# Chat

A small desktop app for chatting with local [Ollama](https://ollama.com) models,
or [cloud ones](#cloud-models), and making images, built with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com).

![A chat with a local model](assets/screenshot.png)

## What you need

Chat models and image models are set up separately, and each works without the
other.

|               | Chat models                                         | Image models                                                                  |
| ------------- | --------------------------------------------------- | ----------------------------------------------------------------------------- |
| Runs on       | Ollama, on this computer or another                 | A Mac with Apple Silicon, ideally with 16 GB of memory or more                |
| Install first | [Ollama](https://ollama.com/download)               | [uv](https://docs.astral.sh/uv/)                                              |
| Set up        | Open Ollama, and leave it running                   | `scripts/setup-images.sh`, once (about 1.1 GB)                                |
| Get a model   | In the Ollama app, or with `ollama pull llama3.2` in a terminal | In the app, under **Models**: FLUX.2 Klein (4.6 GB) or Z-Image Turbo (5.9 GB) |

## Download

For Macs with Apple Silicon (M1 or later). No terminal needed:

1. Install [Ollama](https://ollama.com/download) and open it. Pick a model there
   and send it a message, which downloads the model.
2. Download the `.dmg` file from the
   [latest release](https://github.com/bm611/chat/releases/latest), open it, and
   drag **Chat** onto **Applications**.
3. Open Chat. The first time, macOS says it can't check the app, because it isn't
   notarized by Apple. Close that message, open **System Settings → Privacy &
   Security**, scroll down, and click **Open Anyway**.
   [Apple explains this step](https://support.apple.com/en-us/102445).

Only do this for apps you trust. To check the code yourself, build it as below.

## Build it yourself

This takes [Rust](https://rustup.rs) and, on a Mac, Xcode's command line tools
(`xcode-select --install`).

1. Install [Ollama](https://ollama.com/download), open it, and get a model:

   ```sh
   ollama pull llama3.2
   ```

2. Get the code and start the app:

   ```sh
   git clone https://github.com/bm611/chat.git
   cd chat
   cargo run --release
   ```

   `rust-toolchain.toml` pins the Rust version GPUI needs; rustup installs it on
   the first build.

3. Ask something. Models you pull later show up the next time you open the model
   picker.

To make images too, follow [Images](#images).

To install it as a Mac app that Spotlight can find, run
`scripts/install-mac.sh`. Run it again after changing the code.

## Chat

A chat is named after its first message until a reply finishes, when the chat's
model is asked for a shorter title.

Math in a reply is typeset, whether it is written between `\( \)`, `\[ \]` or
dollar signs. Selecting a formula copies its LaTeX.

[Mermaid](https://mermaid.js.org) code in a reply is drawn as a diagram once all of
it is there: flowcharts, sequence diagrams, timelines, pie charts and more. Models
are told so with every chat, ahead of your own system prompt. The button on a
diagram copies its code. Code with a mistake in it stays code. Links and images in
diagrams are left out.

Click **+** below the prompt to attach images, PDFs and text files, code
included. Only models with vision can see images; any model can read the rest.
What is sent of a PDF is its text, so pages that were scanned have to be attached
as images. When files need more context than Ollama gives a model by default, the
app asks for more, up to what the model has.

The ring beside **Settings** shows how much memory the whole computer is using,
Ollama and other apps included. Click it for the processor too, and to unload
models. How much of a model's context a chat takes up is in the prompt settings,
and below the prompt once it is half full.

Models that can use tools can also search the web, through
[Exa](https://exa.ai). Set `EXA_API_KEY` to turn it on. The model decides when to
search, and its search queries are sent to Exa. The pages it found are listed below
the reply, the ones it links to first, and the line above shows what it searched for.
Sites are only contacted when you open them. With an Ollama model and without
a key for Exa, chats don't leave your Ollama host.

## Cloud models

Models served by [Together AI](https://www.together.ai) can be used beside the
ones in Ollama, or without it. Add an API key under **Settings**, with the gear on
its card, or set `TOGETHER_API_KEY`, then pick a model as usual. Which ones are offered can
be changed there too, as can the endpoint, to use another service with an
OpenAI-compatible API. `TOGETHER_API_KEY` is only ever sent to Together AI.

A chat only goes to the cloud when you pick a cloud model for it. Its messages,
the text of its attached files and any web search results are then sent to the
provider, which may charge for them. Images can't be sent to cloud models yet.

A key typed into the app is kept as plain text in `settings.json`, next to the
chats. The switch on its card hides cloud models without removing the key.

## Images

Images are made on a Mac with Apple Silicon, ideally with 16 GB of memory or
more. They don't need Ollama. To set them up:

1. Install [uv](https://docs.astral.sh/uv/).
2. In a terminal, get this code if you haven't yet, and run the setup:

   ```sh
   git clone https://github.com/bm611/chat.git
   cd chat
   scripts/setup-images.sh
   ```

   It installs a private Python runtime of about 1.1 GB in
   `~/Library/Application Support/chat/image-runtime`.
3. Reopen the app, open **Models** in the sidebar, and download FLUX.2 Klein
   (4.6 GB) or Z-Image Turbo (5.9 GB). They come from Hugging Face.

Click the model's name in the prompt box to switch between models, the ones for
chatting and the ones for images. **Models** shows them in detail, with a tab for
the ones on your computer and one for the cloud, and is where image models are
removed. If [OpenPixel](https://github.com/bm611/openpixel) has
been used on the Mac, its models are shared rather than downloaded again.

A shared model that is removed is gone from OpenPixel as well.

Pick an image model and describe a picture. With FLUX.2 Klein, the next prompt
changes that picture; switch off **Edit last image** to start a new one, or
attach up to three images of your own to work from. The
image model leaves memory two minutes after its last use, or when a text model
is asked something. **Library** in the sidebar shows the images of every chat, and
clicking one opens its chat. Deleting a chat deletes its images.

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
- `TOGETHER_API_KEY`: the key for cloud models from Together AI, found the same
  way. A key saved under **Settings** goes first.
- `CHAT_IMAGE_RUNTIME`: where `scripts/setup-images.sh` puts the Python runtime.
- `CHAT_DATA_DIR`: where chats are kept, one JSON file each, with their images
  in the `images` folder and copies of attached ones in `attachments`. On macOS the
  default is `~/Library/Application Support/chat/conversations`.

## Code

- `src/app.rs`: the window and its state
- `src/markdown.rs`: how replies and code blocks are drawn
- `src/math.rs`, `src/math/`: finding the math in a reply, and typesetting it
- `src/diagram.rs`, `src/diagram/`: drawing Mermaid, with
  [Pele](https://pele.run) from `assets/pele`
- `src/app/picker.rs`, `src/app/models.rs`: the model picker, and the models in
  detail
- `src/app/attachments.rs`, `src/attach.rs`: attached files, and reading them
- `src/app/library.rs`: the images of every chat
- `src/app/sources.rs`: the web searches and sources of a reply
- `src/widgets.rs`: chips, buttons and the look of each model
- `src/theme.rs`, `assets/theme-*.json`: fonts, and the light and dark colours
  the app switches between with the system
- `src/ollama.rs`: the Ollama client
- `src/web.rs`: web search
- `src/usage.rs`: processor and memory use
- `src/images.rs`: runs the image worker
- `worker/`: the image worker, a copy of OpenPixel's with its model catalog
- `src/store.rs`: chat history on disk

`scripts/release-mac.sh` builds the `.dmg` for a release, with the version in
`Cargo.toml`.

Run the tests with `cargo test`, and the worker's with
`python3 -m unittest test_worker` in `worker/`.

## Fonts

Text is set in Proxima Vara or Proxima Nova where the computer has one of them.
They are commercial fonts, so they aren't bundled. Without them, it is set in
Google Sans Flex.

The app bundles Google Sans Flex and Google Sans Code, cut down to fixed
weights, and Faculty Glyphic for headings. Math is set in the KaTeX fonts, from
the `ratex-katex-fonts` crate. All are under the SIL Open Font License; see
`assets/fonts`.

## Icons

The icons are from [Jelly](https://madeofjelly.com) by Minwook Shin, in one color
so they take on the app's. `assets/jelly` says how to add one.

## License

[MIT](LICENSE). The fonts have their own license, as above, and so do Pele, in
`assets/pele`, and the icons, in `assets/jelly`. Models aren't part of the app,
and each comes with its own terms.
