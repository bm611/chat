//! The window: chat history on the left, the open conversation on the right.

mod attachments;
mod library;
mod models;
mod picker;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::Duration,
};

use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::SelectableText,
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, Theme,
        TitleBar, WindowExt as _,
        button::{Button, ButtonRounded, ButtonVariant, ButtonVariants as _},
        clipboard::Clipboard,
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        kbd::Kbd,
        link::Link,
        menu::{DropdownMenu as _, PopupMenuItem},
        message_scroller::{MessageScroller, MessageScrollerState},
        popover::Popover,
        progress::{Progress as ProgressBar, ProgressCircle},
        scroll::ScrollableElement as _,
        spinner::Spinner,
        tooltip::Tooltip,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use jiff::{Timestamp, civil::Date, tz::TimeZone};

use self::library::LibraryItem;
use crate::{
    KEY_CONTEXT, NewChat, OpenSettings, SearchChats, StopGenerating, ToggleSidebar,
    attach::{Body, Draft},
    images::{self, ImageModel, ImageRequest, Job, Progress, STYLES, Shape, Studio, Style},
    markdown,
    ollama::{ChatEvent, ChatOptions, ModelFacts, ModelInfo, Ollama, RunningModel},
    store::{
        Attachment, Conversation, Picture, ReplyStats, Role, Search, Store, attachment_path,
        now_millis, sanitize_title,
    },
    theme::{ACTIVE_ROW, BUBBLE, COMPOSER, DISPLAY_FONT, HOVERED_ROW, IDLE},
    usage::{Meter, Usage},
    web::{self, Exa},
    widgets::{CopyButton, chip, icon_button, logo, main_button},
};

const CONTENT_WIDTH: Pixels = px(768.);
const SIDEBAR_WIDTH: Pixels = px(260.);
const HEADER_HEIGHT: Pixels = px(44.);
const LABEL_SIZE: Pixels = px(12.5);
/// How far the contents of the sidebar are from the sides of their row.
const ROW_PADDING: Pixels = px(10.);

/// Where the title bar's contents start, and where they do past the traffic
/// lights, which macOS hides in fullscreen.
const TITLE_BAR_PADDING: Pixels = px(12.);
const TRAFFIC_LIGHTS_PADDING: Pixels = px(80.);
/// The sidebar toggle and search buttons in the title bar.
const HEADER_BUTTONS_WIDTH: Pixels = px(62.);
/// Room for the three window buttons the title bar draws off macOS. Linux can
/// put them on either side.
const END_CONTROLS_WIDTH: Pixels = px(if cfg!(target_os = "macos") { 0. } else { 102. });
const START_CONTROLS_WIDTH: Pixels = px(if cfg!(target_os = "linux") { 102. } else { 0. });

const COMPOSER_WIDTH: Pixels = px(768.);
/// The prompt has room for one line when it is empty, and grows from there.
const MIN_PROMPT_ROWS: usize = 1;
/// The prompt grows with its text up to this many lines, then scrolls.
const MAX_PROMPT_ROWS: usize = 10;
/// The shorter side of a picture in a chat.
const PICTURE_SIZE: f32 = 440.;
/// Where someone new gets what chatting takes, and a first model.
const OLLAMA_DOWNLOAD: &str = "https://ollama.com/download";
const PULL_COMMAND: &str = "ollama pull llama3.2";
const OLLAMA_NEEDED: &str =
    "Chat models run through Ollama, a free app. Install it, open it, then try again.";
const MODEL_NEEDED: &str = "Download a first model in the Ollama app, or with this in a terminal:";
/// The app may be installed without its source, so this can't just name a script.
const IMAGE_SETUP: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "#images");
const IMAGES_NEEDED: &str = "Not set up yet. Making images takes a Mac with Apple Silicon, \
    ideally with 16 GB of memory or more, and a one-time setup of about 1.1 GB. \
    Reopen the app afterwards.";
/// How often the processor and memory use in the sidebar is measured.
const USAGE_INTERVAL: Duration = Duration::from_secs(2);
/// How long an image model stays in memory after its last use.
const STUDIO_REST: Duration = Duration::from_secs(120);
/// What Ollama gives a model when no context size is asked for.
const DEFAULT_CONTEXT: u64 = 4096;
/// About as much as a model spends on one image.
const IMAGE_TOKENS: u64 = 4000;
/// A narrow window than this has room for one card in a row.
const USAGE_POPOVER_WIDTH: Pixels = px(252.);

/// A conversation, plus the state that only matters while the app is running.
struct Chat {
    data: Conversation,
    /// The reply being streamed. Dropping it stops the generation.
    reply: Option<Task<()>>,
    /// What the reply is searching the web for right now.
    searching: Option<SharedString>,
    /// The picture being made, when the reply is one.
    drawing: Option<Drawing>,
    /// The title being written. Dropping it cancels the request.
    titling: Option<Task<()>>,
    error: Option<SharedString>,
}

impl Chat {
    fn new(data: Conversation) -> Self {
        Self {
            data,
            reply: None,
            searching: None,
            drawing: None,
            titling: None,
            error: None,
        }
    }
}

enum ReplyEvent {
    Progress(ChatEvent),
    Finished(anyhow::Result<ReplyStats>),
}

struct Drawing {
    shape: Shape,
    progress: Progress,
    _job: Job,
}

/// What an image job reports: how far it is, then what came of it.
enum JobEvent<T> {
    Progress(Progress),
    Finished(anyhow::Result<T>),
}

struct Download {
    model: &'static ImageModel,
    progress: Progress,
    _job: Job,
    _task: Task<()>,
}

enum Models {
    Loading,
    Ready,
    Failed(SharedString),
}

enum SettingsStatus {
    Saved,
    Failed(SharedString),
}

/// A model's name as shown. Ollama's default tag says nothing, so it is left
/// out, and some models are better known by another name.
fn display_name(name: &str) -> String {
    let name = name.strip_suffix(":latest").unwrap_or(name);
    let (model, tag) = name.split_once(':').unwrap_or((name, ""));
    let known = match model {
        "lfm3" => "Liquid FM 3",
        _ => return name.to_string(),
    };
    format!("{known} {tag}").trim_end().to_string()
}

/// What is beside the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Chat,
    Library,
    Settings,
}

pub struct ChatApp {
    store: Store,
    ollama: Ollama,
    /// Web search, once a key for it has been found.
    exa: Option<Exa>,
    /// Image generation, once it has been set up.
    studio: Option<Studio>,
    /// Unloads the image model after a while without use.
    resting: Option<Task<()>>,
    /// The image models that are ready to use.
    installed: Vec<&'static ImageModel>,
    download: Option<Download>,
    /// The model that couldn't be downloaded or removed, and why.
    download_error: Option<(&'static ImageModel, SharedString)>,
    /// The model whose files are being deleted.
    removing: Option<(&'static ImageModel, Task<()>)>,
    shape: Shape,
    style: Option<&'static Style>,
    /// Whether the next prompt changes the chat's latest picture, for models
    /// that can, rather than making a new one.
    edit_last: bool,
    /// Most recently used first.
    chats: Vec<Chat>,
    /// The open chat, or `None` for a new one that has no messages yet.
    current: Option<String>,
    models: Models,
    /// The models Ollama has.
    model_list: Vec<ModelInfo>,
    /// The request for models in flight. Dropping it ignores the answer.
    models_request: Option<Task<()>>,
    /// The name of the chat model or the key of the image model in use.
    selected: Option<String>,
    /// What the model list leaves out, for the models asked about so far.
    facts: HashMap<ModelInfo, ModelFacts>,
    facts_request: Option<Task<()>>,
    /// Only the picker shows them, so they can wait until it is first opened.
    wants_facts: bool,
    picker_open: bool,
    picker_focus: FocusHandle,
    models_scroll: ScrollHandle,
    input: Entity<TextareaState>,
    /// The chat whose title is being edited inline, if any.
    renaming: Option<String>,
    rename: Entity<InputState>,
    /// Prompt settings behind the sliders button.
    options_open: bool,
    options_focus: FocusHandle,
    system_prompt: Entity<InputState>,
    temperature: f32,
    thinking: Option<bool>,
    /// Whether files are being dragged over the window.
    drop_hover: bool,
    /// The files that go with the next message.
    drafts: Vec<Draft>,
    /// Files being read. Dropping it leaves them out.
    attaching: Option<Task<()>>,
    /// Which files couldn't be attached, and why.
    attach_error: Option<SharedString>,
    scroller: Entity<MessageScrollerState>,
    sidebar_open: bool,
    /// How busy the computer is, once that has been measured.
    usage: Option<Usage>,
    usage_open: bool,
    usage_focus: FocusHandle,
    running: Option<Vec<RunningModel>>,
    running_request: Option<Task<()>>,
    unloading: HashSet<String>,
    usage_error: Option<SharedString>,
    search_open: bool,
    search: Entity<InputState>,
    page: Page,
    library: Vec<LibraryItem>,
    /// The files of the pictures that have a thumbnail.
    thumbnails: HashSet<String>,
    thumbnails_request: Option<Task<()>>,
    settings_host: Entity<InputState>,
    settings_status: Option<SettingsStatus>,
    /// For the parts that are drawn without a context of the app's own.
    this: WeakEntity<Self>,
    placeholder: &'static str,
    _subscriptions: Vec<Subscription>,
}

impl ChatApp {
    pub fn new(store: Store, ollama: Ollama, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chats = store.load().into_iter().map(Chat::new).collect();

        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(MIN_PROMPT_ROWS, MAX_PROMPT_ROWS)
                .submit_on_enter(true)
                .placeholder("Ask anything")
        });
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search chats and messages"));
        let saved = store.load_settings();
        let saved_host = if saved.ollama_host.trim().is_empty() {
            Ollama::default_host()
        } else {
            saved.ollama_host
        };
        let settings_host = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("127.0.0.1:11434")
                .default_value(saved_host)
        });
        let rename = cx.new(|cx| InputState::new(window, cx).placeholder("Chat title"));
        let system_prompt = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("System instructions (optional)")
                .default_value(saved.system_prompt.clone())
        });
        let temperature = saved.temperature.unwrap_or(0.7);
        let thinking = saved.thinking;

        let _subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            // Follow the system between light and dark.
            cx.observe_window_appearance(window, |_, window, cx| {
                Theme::sync_system_appearance(Some(window), cx)
            }),
            // Keep what has arrived of any reply that quitting cuts short.
            cx.on_app_quit(|this, cx| {
                let replying: Vec<String> = this
                    .chats
                    .iter()
                    .filter(|chat| chat.reply.is_some())
                    .map(|chat| chat.data.id.clone())
                    .collect();
                for id in replying {
                    this.finish_reply(&id, Ok(None), cx);
                }
                this.download = None;
                async {}
            }),
            cx.subscribe(&search, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&settings_host, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.settings_status = None;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&rename, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } | InputEvent::Blur => {
                    this.commit_rename(window, cx)
                }
                _ => {}
            }),
            cx.subscribe(&system_prompt, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];

        input.update(cx, |input, cx| input.focus(window, cx));

        let mut this = Self {
            store,
            ollama,
            exa: None,
            studio: None,
            resting: None,
            installed: Vec::new(),
            download: None,
            download_error: None,
            removing: None,
            shape: Shape::default(),
            style: None,
            edit_last: true,
            chats,
            current: None,
            models: Models::Loading,
            model_list: Vec::new(),
            models_request: None,
            selected: None,
            facts: HashMap::new(),
            facts_request: None,
            wants_facts: false,
            picker_open: false,
            picker_focus: cx.focus_handle(),
            models_scroll: ScrollHandle::new(),
            input,
            renaming: None,
            rename,
            options_open: false,
            options_focus: cx.focus_handle(),
            system_prompt,
            temperature,
            thinking,
            drop_hover: false,
            drafts: Vec::new(),
            attaching: None,
            attach_error: None,
            scroller,
            sidebar_open: true,
            usage: None,
            usage_open: false,
            usage_focus: cx.focus_handle(),
            running: None,
            running_request: None,
            unloading: HashSet::new(),
            usage_error: None,
            search_open: false,
            search,
            page: Page::Chat,
            library: Vec::new(),
            thumbnails: HashSet::new(),
            thumbnails_request: None,
            settings_host,
            settings_status: None,
            this: cx.weak_entity(),
            placeholder: "Ask anything",
            _subscriptions,
        };
        this.load_models(cx);

        // Redraw now and then, so the history's date groups move on at midnight.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        this
    }

    /// Turn on web search if there is a key for it.
    pub fn find_exa(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || tx.send(web::find_key()));
        cx.spawn(async move |this, cx| {
            let Ok(Some(key)) = rx.await else { return };
            this.update(cx, |this, _| this.exa = Some(Exa::new(&key)))
                .ok();
        })
        .detach();
    }

    /// Offer image models if `scripts/setup-images.sh` has been run.
    pub fn find_studio(&mut self) {
        self.studio = Studio::open(self.store.studio_dir());
    }

    /// Keep the processor and memory use in the sidebar up to date.
    pub fn watch_usage(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut meter = Meter::start();
            let mut pause = sysinfo::MINIMUM_CPU_UPDATE_INTERVAL;
            loop {
                cx.background_executor().timer(pause).await;
                pause = USAGE_INTERVAL;
                match this.read_with(cx, |this, _| this.sidebar_open) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => break,
                }
                let reading = cx.background_executor().spawn(async move {
                    let usage = meter.read();
                    (meter, usage)
                });
                let usage;
                (meter, usage) = reading.await;
                let updated = this.update(cx, |this, cx| {
                    if this.usage != Some(usage) {
                        this.usage = Some(usage);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // With the sidebar hidden, searching means showing both.
        self.search_open = !(self.search_open && self.sidebar_open);
        if self.search_open {
            self.sidebar_open = true;
            self.search.update(cx, |search, cx| {
                search.set_value("", window, cx);
                search.focus(window, cx);
            });
        } else {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn saved_host(&self) -> String {
        let settings = self.store.load_settings();
        if settings.ollama_host.trim().is_empty() {
            Ollama::default_host()
        } else {
            settings.ollama_host
        }
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Settings {
            self.page = Page::Chat;
            self.input.update(cx, |input, cx| input.focus(window, cx));
        } else {
            let host = self.saved_host();
            self.settings_host
                .update(cx, |input, cx| input.set_value(host, window, cx));
            self.settings_status = None;
            self.page = Page::Settings;
        }
        cx.notify();
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.settings_host.read(cx).value().trim().to_string();
        let host = if typed.is_empty() {
            Ollama::default_host()
        } else {
            typed
        };
        let mut settings = self.store.load_settings();
        settings.ollama_host = host.clone();
        match self.store.save_settings(&settings) {
            Ok(()) => {
                self.settings_host
                    .update(cx, |input, cx| input.set_value(host.clone(), window, cx));
                self.settings_status = Some(SettingsStatus::Saved);
                self.ollama = Ollama::new(&host);
                self.facts.clear();
                self.load_models(cx);
            }
            Err(err) => {
                self.settings_status = Some(SettingsStatus::Failed(format!("{err:#}").into()));
            }
        }
        cx.notify();
    }

    fn chat(&self, id: &str) -> Option<&Chat> {
        self.chats.iter().find(|chat| chat.data.id == id)
    }

    fn chat_mut(&mut self, id: &str) -> Option<&mut Chat> {
        self.chats.iter_mut().find(|chat| chat.data.id == id)
    }

    fn current_chat(&self) -> Option<&Chat> {
        self.chat(self.current.as_deref()?)
    }

    fn is_replying(&self) -> bool {
        self.current_chat().is_some_and(|chat| chat.reply.is_some())
    }

    /// Whether the model can be picked, even if it isn't downloaded yet.
    fn has_model(&self, key: &str) -> bool {
        self.model_list.iter().any(|model| model.name == key)
            || self.studio.is_some() && images::find(key).is_some()
    }

    /// The selected model, if it is one that makes images.
    fn image_model(&self) -> Option<&'static ImageModel> {
        images::find(self.selected.as_ref()?)
    }

    /// The picture that the next prompt could change.
    fn editable_picture(&self) -> Option<&Picture> {
        self.image_model().filter(|m| m.supports_editing)?;
        self.current_chat()?.data.pictures().next_back()
    }

    fn can_send(&self, cx: &App) -> bool {
        !self.is_replying()
            && self.selected.is_some()
            && self
                .image_model()
                .is_none_or(|model| self.installed.contains(&model))
            && self.attaching.is_none()
            && self.attachment_problem().is_none()
            // Files can speak for themselves, but not to an image model.
            && (!self.input.read(cx).value().trim().is_empty()
                || !self.drafts.is_empty() && self.image_model().is_none())
    }

    fn load_models(&mut self, cx: &mut Context<Self>) {
        self.models = Models::Loading;
        cx.notify();
        self.fetch_models(false, cx);
    }

    /// Ask for the models again without disturbing what is on screen.
    fn refresh_models(&mut self, cx: &mut Context<Self>) {
        if self.models_request.is_none() {
            self.fetch_models(true, cx);
        }
    }

    /// Replaces any request in flight, which may be for a previous host.
    fn fetch_models(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let ollama = self.ollama.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || tx.send(ollama.models()));
        self.models_request = Some(cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else { return };
            this.update(cx, |this, cx| {
                this.models_request = None;
                match result {
                    Ok(models) => {
                        this.models = Models::Ready;
                        this.set_models(models);
                        if this.wants_facts {
                            this.describe_models(cx);
                        }
                    }
                    // A list already shown is better than an error.
                    Err(_) if quiet && !this.model_list.is_empty() => {}
                    Err(err) => {
                        this.models = Models::Failed(err.to_string().into());
                        // Making images doesn't take Ollama.
                        if this.studio.is_some() {
                            this.set_models(Vec::new());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn installed_models(&self) -> Vec<&'static ImageModel> {
        let Some(studio) = &self.studio else {
            return Vec::new();
        };
        let models = images::models().iter();
        models.filter(|model| studio.is_installed(model)).collect()
    }

    /// Take in what Ollama has now, and which image models are downloaded.
    fn set_models(&mut self, models: Vec<ModelInfo>) {
        self.model_list = models;
        self.installed = self.installed_models();
        self.select_model();
    }

    /// Select the open chat's model. A new chat keeps the one selected, then
    /// falls back to the last one used, then to the first one there is.
    fn select_model(&mut self) {
        if let Some(chat) = self.current_chat() {
            // One whose model was removed asks for a new choice.
            let model = chat.data.model.clone();
            self.selected = self.has_model(&model).then_some(model);
            return;
        }
        let last = self.chats.first().map(|chat| chat.data.model.clone());
        let first = match self.model_list.first() {
            Some(model) => Some(model.name.clone()),
            None => images::models().first().map(ImageModel::key),
        };
        let candidates = [self.selected.take(), last, first];
        self.selected = candidates
            .into_iter()
            .flatten()
            .find(|model| self.has_model(model));
    }

    fn open_chat(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Chat;
        if self.current != id {
            self.current = id;
            self.select_model();
            let count = self.current_chat().map_or(0, |c| c.data.messages.len());
            self.scroller.update(cx, |s, cx| s.reset(count, cx));
            self.edit_last = true;
            let latest = self
                .current_chat()
                .and_then(|c| c.data.pictures().next_back());
            if let Some(picture) = latest {
                self.shape = Shape::of(picture);
            }
        }
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let Some(model) = self.selected.clone() else {
            return;
        };
        self.persist_prompt_options(cx);
        let attachments = match self.store.keep_attachments(&self.drafts) {
            Ok(attachments) => attachments,
            Err(err) => {
                self.attach_error = Some(format!("{err:#}").into());
                return cx.notify();
            }
        };
        self.drafts.clear();
        self.attach_error = None;
        let text = self.input.read(cx).value().trim().to_string();
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));

        // Take the chat out and put it back first: it is now the most recent.
        let existing = self
            .current
            .as_ref()
            .and_then(|id| self.chats.iter().position(|chat| &chat.data.id == id));
        let mut chat = match existing {
            Some(ix) => self.chats.remove(ix),
            None => {
                let title = match attachments.first() {
                    Some(file) if text.is_empty() => &file.name,
                    _ => &text,
                };
                Chat::new(Conversation::new(title, model))
            }
        };
        chat.data.push(Role::User, text);
        if let Some(message) = chat.data.messages.last_mut() {
            message.attachments = attachments;
        }
        let id = chat.data.id.clone();
        self.chats.insert(0, chat);
        self.current = Some(id.clone());
        self.start_reply(&id, cx);
    }

    /// Ask the model to answer the last message of a chat.
    fn start_reply(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chat(id) else { return };
        if let Some(model) = images::find(&chat.data.model) {
            return self.start_picture(id, model, cx);
        }
        // Two models at once can be more than the memory holds.
        if let Some(studio) = &self.studio {
            studio.rest();
        }
        let ollama = self.ollama.clone();
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        chat.error = None;
        // A title still being written would hold up the reply.
        chat.titling = None;
        let model = chat.data.model.clone();
        let reply_model = model.clone();
        let messages = chat.data.messages.clone();
        let options = ChatOptions {
            system_prompt: self.system_prompt.read(cx).value().trim().to_string(),
            temperature: Some(self.temperature),
            thinking: self.thinking,
        };
        self.save(id, cx);
        let can_search = self
            .model_list
            .iter()
            .any(|info| info.name == model && info.can_use_tools());
        let exa = self.exa.clone().filter(|_| can_search);
        let images = self.can_see(&model).then(|| self.store.attachments_dir());

        let (tx, mut rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            // Sending fails once the reply task is dropped, which hangs up.
            let on_event = |event| tx.unbounded_send(ReplyEvent::Progress(event)).is_ok();
            let result = ollama.chat_with(
                &model,
                &messages,
                images.as_deref(),
                exa.as_ref(),
                &options,
                on_event,
            );
            tx.unbounded_send(ReplyEvent::Finished(result)).ok();
        });

        let task = cx.spawn({
            let id = id.to_string();
            async move |this, cx| {
                while let Some(event) = rx.next().await {
                    let updated = this.update(cx, |this, cx| match event {
                        ReplyEvent::Progress(ChatEvent::Text(text)) => {
                            this.append_reply(&id, &text, cx)
                        }
                        ReplyEvent::Progress(ChatEvent::Searching(query)) => {
                            this.start_search(&id, query, cx)
                        }
                        ReplyEvent::Progress(ChatEvent::Searched(search)) => {
                            this.finish_search(&id, search, cx)
                        }
                        ReplyEvent::Finished(result) => {
                            // Stopping finishes without an error too, so only
                            // here is it known that the reply ran to its end.
                            let succeeded = result.is_ok();
                            this.finish_reply(&id, result.map(Some), cx);
                            if succeeded {
                                this.start_title(&id, cx);
                            }
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            }
        });
        if let Some(chat) = self.chat_mut(id) {
            // Filled in as the reply streams; empty means "thinking".
            chat.data.push(Role::Assistant, String::new());
            if let Some(reply) = chat.data.messages.last_mut() {
                reply.model = Some(reply_model);
            }
            chat.reply = Some(task);
        }
        self.sync_rows(id, cx);
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
    }

    /// Make a picture of the last message of a chat, or change the latest one.
    fn start_picture(&mut self, id: &str, model: &'static ImageModel, cx: &mut Context<Self>) {
        let studio = self.studio.clone();
        let (shape, style) = (self.shape, self.style);
        let edit_last = self.edit_last && model.supports_editing;
        let attachments_dir = self.store.attachments_dir();
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        let Some(studio) = studio else {
            chat.error = Some("Image generation isn’t set up. Settings has the steps.".into());
            return cx.notify();
        };
        let Some(message) = chat.data.messages.last() else {
            return;
        };
        let prompt = message.content.clone();
        let attached = message.attachments.iter().filter_map(Attachment::image);
        let attached = attached
            .map(|file| attachment_path(&attachments_dir, file))
            .collect();
        chat.error = None;
        chat.titling = None;
        let edit = chat.data.pictures().next_back().cloned();
        let request = ImageRequest {
            model,
            prompt,
            style,
            shape,
            edit: edit.filter(|_| edit_last),
            attached,
        };
        self.resting = None;
        self.save(id, cx);

        let (tx, mut rx) = mpsc::unbounded();
        let steps = tx.clone();
        let job = studio.generate(
            request,
            move |progress| {
                steps.unbounded_send(JobEvent::Progress(progress)).ok();
            },
            move |result| {
                tx.unbounded_send(JobEvent::Finished(result)).ok();
            },
        );
        let task = cx.spawn({
            let id = id.to_string();
            async move |this, cx| {
                while let Some(event) = rx.next().await {
                    let updated = this.update(cx, |this, cx| match event {
                        JobEvent::Progress(progress) => {
                            let drawing = this.chat_mut(&id).and_then(|c| c.drawing.as_mut());
                            if let Some(drawing) = drawing {
                                drawing.progress = progress;
                            }
                            this.sync_rows(&id, cx);
                        }
                        JobEvent::Finished(result) => this.finish_picture(&id, result, cx),
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            }
        });
        if let Some(chat) = self.chat_mut(id) {
            let reply_model = chat.data.model.clone();
            chat.data.push(Role::Assistant, String::new());
            if let Some(reply) = chat.data.messages.last_mut() {
                reply.model = Some(reply_model);
            }
            chat.reply = Some(task);
            chat.drawing = Some(Drawing {
                shape,
                progress: Progress {
                    message: "Starting…".into(),
                    fraction: None,
                },
                _job: job,
            });
        }
        self.sync_rows(id, cx);
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
    }

    fn finish_picture(
        &mut self,
        id: &str,
        result: anyhow::Result<Picture>,
        cx: &mut Context<Self>,
    ) {
        let result = result.map(|picture| {
            let reply = self
                .chat_mut(id)
                .and_then(|chat| chat.data.messages.last_mut());
            if let Some(reply) = reply {
                reply.picture = Some(picture);
            }
            None
        });
        let is_current = self.current.as_deref() == Some(id);
        if result.is_ok() && is_current {
            self.edit_last = true;
        }
        self.finish_reply(id, result, cx);
        self.refresh_library(cx);
        if is_current {
            self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        }
        self.resting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STUDIO_REST).await;
            this.update(cx, |this, _| {
                if let Some(studio) = &this.studio {
                    studio.rest();
                }
            })
            .ok();
        }));
    }

    fn start_download(&mut self, model: &'static ImageModel, cx: &mut Context<Self>) {
        let Some(studio) = &self.studio else { return };
        self.download_error = None;
        let (tx, mut rx) = mpsc::unbounded();
        let steps = tx.clone();
        let job = studio.download(
            model,
            move |progress| {
                steps.unbounded_send(JobEvent::Progress(progress)).ok();
            },
            move |result| {
                tx.unbounded_send(JobEvent::Finished(result)).ok();
            },
        );
        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    match event {
                        JobEvent::Progress(progress) => {
                            if let Some(download) = &mut this.download {
                                download.progress = progress;
                            }
                        }
                        JobEvent::Finished(result) => {
                            this.download_error =
                                result.err().map(|err| (model, err.to_string().into()));
                            this.set_models(this.model_list.clone());
                            // Last, as it holds this very task.
                            this.download = None;
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        self.download = Some(Download {
            model,
            progress: Progress {
                message: "Starting…".into(),
                fraction: None,
            },
            _job: job,
            _task: task,
        });
        cx.notify();
    }

    /// Ask where to put a copy of a picture.
    fn export_picture(&mut self, id: String, picture: PathBuf, cx: &mut Context<Self>) {
        let Some(chat) = self.chat(&id) else { return };
        let name: String = chat
            .data
            .title
            .chars()
            .map(|c| if "/:\\\0".contains(c) { ' ' } else { c })
            .collect();
        let name = format!("{}.png", name.trim_matches([' ', '.', '…']));
        let dir = dirs::picture_dir().unwrap_or_default();
        let answer = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(target))) = answer.await else {
                return;
            };
            let copied = cx
                .background_executor()
                .spawn(async move { std::fs::copy(picture, target) })
                .await;
            if let Err(err) = copied {
                this.update(cx, |this, cx| {
                    if let Some(chat) = this.chat_mut(&id) {
                        chat.error = Some(format!("could not save the image: {err}").into());
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn stop_reply(&mut self, cx: &mut Context<Self>) {
        if self.is_replying()
            && let Some(id) = self.current.clone()
        {
            self.finish_reply(&id, Ok(None), cx);
        }
    }

    fn append_reply(&mut self, id: &str, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let Some(message) = self
            .chat_mut(id)
            .and_then(|chat| chat.data.messages.last_mut())
        else {
            return;
        };
        message.content.push_str(text);
        self.sync_rows(id, cx);
    }

    fn start_search(&mut self, id: &str, query: String, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        chat.searching = Some(query.into());
        self.sync_rows(id, cx);
    }

    fn finish_search(&mut self, id: &str, search: Search, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        chat.searching = None;
        if let Some(reply) = chat.data.messages.last_mut() {
            reply.searches.push(search);
            // Keep "Let me look that up." apart from the answer after it.
            if !reply.content.is_empty() && !reply.content.ends_with("\n\n") {
                reply.content.push_str("\n\n");
            }
        }
        self.sync_rows(id, cx);
    }

    /// End the reply: it is complete, it failed, or the user stopped it, which
    /// leaves no stats.
    fn finish_reply(
        &mut self,
        id: &str,
        result: anyhow::Result<Option<ReplyStats>>,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        chat.reply = None;
        chat.searching = None;
        // Cancels the picture, unless it is done.
        chat.drawing = None;
        match result {
            Ok(stats) => {
                chat.error = None;
                if let Some(reply) = chat.data.messages.last_mut() {
                    reply.stats = stats;
                }
            }
            Err(err) => chat.error = Some(err.to_string().into()),
        }
        chat.data
            .messages
            .pop_if(|last| last.role == Role::Assistant && last.is_empty());
        self.save(id, cx);
        self.sync_rows(id, cx);
    }

    /// Ask the model to name a chat it hasn't named yet. Failing is silent: the
    /// old title stays, and the next reply tries again.
    fn start_title(&mut self, id: &str, cx: &mut Context<Self>) {
        let ollama = self.ollama.clone();
        let Some(chat) = self.chat(id).filter(|chat| !chat.data.titled) else {
            return;
        };
        let first = |role| {
            chat.data.messages.iter().find_map(|m| {
                let names: Vec<_> = m.attachments.iter().map(|file| &*file.name).collect();
                match m.content.is_empty() {
                    _ if m.role != role => None,
                    false => Some(m.content.clone()),
                    true if !names.is_empty() => Some(names.join(", ")),
                    true => None,
                }
            })
        };
        let (Some(question), Some(answer)) = (first(Role::User), first(Role::Assistant)) else {
            return;
        };
        let model = chat.data.model.clone();
        let has_attachments = chat.data.messages.iter().any(|m| !m.attachments.is_empty());

        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            // The receiver goes with the task, which hangs up.
            let result = ollama.title(&model, &question, &answer, has_attachments, || {
                !tx.is_canceled()
            });
            tx.send(result).ok();
        });

        let task = cx.spawn({
            let id = id.to_string();
            async move |this, cx| {
                let result = rx.await;
                this.update(cx, |this, cx| {
                    let Some(ix) = this.chats.iter().position(|chat| chat.data.id == id) else {
                        return;
                    };
                    let chat = &mut this.chats[ix];
                    chat.titling = None;
                    let Ok(Ok(title)) = result else { return };
                    chat.data.title = title;
                    chat.data.titled = true;
                    // Not `save`, which would show a failure in the chat.
                    if let Err(err) = this.store.save(&chat.data) {
                        eprintln!("could not save the title: {err:#}");
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        if let Some(chat) = self.chat_mut(id) {
            chat.titling = Some(task);
        }
    }

    fn save(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chat(id) else { return };
        if let Err(err) = self.store.save(&chat.data)
            && let Some(chat) = self.chat_mut(id)
        {
            chat.error = Some(format!("{err:#}").into());
        }
        cx.notify();
    }

    fn delete_chat(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = self.store.delete(id) {
            if let Some(chat) = self.chat_mut(id) {
                chat.error = Some(format!("{err:#}").into());
            }
            cx.notify();
            return;
        }
        if let Some(ix) = self.chats.iter().position(|chat| chat.data.id == id) {
            let chat = self.chats.remove(ix);
            self.store.delete_files(&chat.data);
            self.refresh_library(cx);
        }
        if self.current.as_deref() == Some(id) {
            let page = self.page;
            self.open_chat(None, window, cx);
            self.page = page;
        }
        cx.notify();
    }

    fn confirm_delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chat(&id) else { return };
        let title: SharedString = match chat.data.pictures().count() {
            0 => format!("“{}” will be deleted.", chat.data.title),
            1 => format!("“{}” and its image will be deleted.", chat.data.title),
            n => format!("“{}” and its {n} images will be deleted.", chat.data.title),
        }
        .into();
        let app = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id) = (app.clone(), id.clone());
            alert
                .title("Delete this chat?")
                .description(title.clone())
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    app.update(cx, |this, cx| this.delete_chat(&id, window, cx))
                        .ok();
                    true
                })
        });
    }

    /// Start editing a chat's title right where it sits in the sidebar.
    fn start_rename(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let title = self
            .chat(&id)
            .map(|chat| chat.data.display_title())
            .unwrap_or_default();
        self.renaming = Some(id);
        self.rename.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.renaming.take() else {
            return;
        };
        let value = self.rename.read(cx).value();
        let title = sanitize_title(&value);
        if !title.is_empty()
            && let Some(chat) = self.chat_mut(&id)
        {
            chat.data.title = title;
            chat.data.titled = true;
            chat.data.updated_at = now_millis();
        }
        if let Some(data) = self.chat(&id).map(|chat| chat.data.clone()) {
            if let Err(err) = self.store.save(&data) {
                eprintln!("could not save the title: {err:#}");
            }
            // Bring the edited chat back to its place in the history.
            if let Some(ix) = self.chats.iter().position(|chat| chat.data.id == id) {
                let chat = self.chats.remove(ix);
                self.chats.insert(0, chat);
            }
        }
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        chat.data.pinned = !chat.data.pinned;
        self.save(id, cx);
    }

    /// Whether files are being dragged over the window, for the drop overlay.
    fn set_drop_hover(&mut self, hover: bool, cx: &mut Context<Self>) {
        if self.drop_hover != hover {
            self.drop_hover = hover;
            cx.notify();
        }
    }

    fn set_usage_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.usage_open = open;
        if open {
            self.usage_error = None;
            self.refresh_running(cx);
        }
        cx.notify();
    }

    fn refresh_running(&mut self, cx: &mut Context<Self>) {
        let ollama = self.ollama.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || tx.send(ollama.running()).ok());
        self.running_request = Some(cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else { return };
            this.update(cx, |this, cx| {
                this.running_request = None;
                match result {
                    Ok(models) => {
                        this.running = Some(models);
                        this.usage_error = None;
                    }
                    Err(err) => this.usage_error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn unload_model(&mut self, model: String, cx: &mut Context<Self>) {
        if !self.unloading.insert(model.clone()) {
            return;
        }
        self.usage_error = None;
        let ollama = self.ollama.clone();
        let target = model.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || tx.send(ollama.unload(&target)).ok());
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else { return };
            this.update(cx, |this, cx| {
                this.unloading.remove(&model);
                match result {
                    Ok(()) => {
                        if let Some(running) = &mut this.running {
                            running.retain(|m| m.name != model);
                        }
                    }
                    Err(err) => this.usage_error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn set_options_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.options_open = open;
        if !open {
            self.persist_prompt_options(cx);
        }
        cx.notify();
    }

    fn persist_prompt_options(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.store.load_settings();
        settings.system_prompt = self.system_prompt.read(cx).value().trim().to_string();
        settings.temperature = Some(self.temperature);
        settings.thinking = self.thinking;
        if let Err(err) = self.store.save_settings(&settings) {
            eprintln!("could not save prompt settings: {err:#}");
        }
    }

    /// How much of the selected model's context the thread is estimated to use.
    /// Returns the percentage, the limit as shown, the estimate, the limit and
    /// whether the model's real limit is known yet.
    fn context_usage(&self, cx: &App) -> Option<(f32, String, u64, u64, bool)> {
        let selected = self.selected.as_ref()?;
        if images::find(selected).is_some() {
            return None;
        }
        let known = self
            .model_list
            .iter()
            .find(|model| &model.name == selected)
            .and_then(|model| self.facts.get(model))
            .and_then(|facts| facts.context_length);
        let limit = known.unwrap_or(DEFAULT_CONTEXT).max(1);
        let mut bytes = self.system_prompt.read(cx).value().len() as u64;
        bytes += self.input.read(cx).value().len() as u64;
        let mut images = 0_u64;
        if let Some(chat) = self.current_chat() {
            for message in &chat.data.messages {
                bytes += message.content.len() as u64;
                for file in &message.attachments {
                    match &file.content {
                        crate::store::AttachmentContent::Text(text) => bytes += text.len() as u64,
                        crate::store::AttachmentContent::Image(_) => images += 1,
                    }
                }
            }
        }
        for draft in &self.drafts {
            match &draft.body {
                Body::Text(text) => bytes += text.len() as u64,
                Body::Image(_) => images += 1,
            }
        }
        let tokens = bytes / 4 + images * IMAGE_TOKENS;
        let percent = (tokens as f32 / limit as f32 * 100.).clamp(0., 100.);
        let label = match limit {
            0..1024 => limit.to_string(),
            _ if limit % 1024 == 0 => format!("{}k", limit / 1024),
            _ => format!("{:.1}k", limit as f64 / 1024.),
        };
        Some((percent, label, tokens, limit, known.is_some()))
    }

    /// Remove one message from the open chat.
    fn delete_message(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let Some(chat) = self.chat_mut(&id) else {
            return;
        };
        if chat.reply.is_some() || ix >= chat.data.messages.len() {
            return;
        }
        chat.data.messages.remove(ix);
        self.save(&id, cx);
        self.sync_rows(&id, cx);
    }

    /// Put a user message back in the composer and drop what followed it.
    fn edit_message(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let Some(chat) = self.chat_mut(&id) else {
            return;
        };
        if chat.reply.is_some() {
            return;
        }
        let Some(message) = chat.data.messages.get(ix) else {
            return;
        };
        if message.role != Role::User {
            return;
        }
        let content = message.content.clone();
        chat.data.messages.truncate(ix);
        self.save(&id, cx);
        self.sync_rows(&id, cx);
        self.input.update(cx, |input, cx| {
            input.set_value(content, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// Ask the model to answer the last user message again, optionally with a
    /// different model.
    fn regenerate(&mut self, ix: usize, with_model: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let Some(chat) = self.chat_mut(&id) else {
            return;
        };
        if chat.reply.is_some() || ix + 1 != chat.data.messages.len() {
            return;
        }
        let Some(message) = chat.data.messages.get(ix) else {
            return;
        };
        if message.role != Role::Assistant {
            return;
        }
        chat.data.messages.truncate(ix);
        if let Some(model) = &with_model {
            chat.data.model = model.clone();
        }
        if let Some(model) = with_model {
            self.selected = Some(model);
        }
        self.start_reply(&id, cx);
    }

    /// Copy the chat up to and including `ix` into a new branch.
    fn fork_chat(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.current_chat() else {
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let tag = stamp.as_nanos().to_string();
        let mut fork = chat.data.clone();
        fork.id = format!("{tag}-fork");
        fork.title = sanitize_title(&format!("{} (fork)", fork.display_title()));
        fork.titled = true;
        fork.pinned = false;
        fork.updated_at = stamp.as_millis() as u64;
        fork.messages.truncate((ix + 1).min(fork.messages.len()));

        let copy_picture = |picture: &mut Picture| {
            let old = picture.clone();
            let file = format!(
                "{tag}-{}",
                std::path::Path::new(&old.file)
                    .file_name()?
                    .to_string_lossy()
            );
            let new = Picture {
                file: file.clone(),
                ..old.clone()
            };
            let source = self.store.picture_path(&old);
            let target = self.store.picture_path(&new);
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::copy(&source, &target);
            let _ = std::fs::copy(source.with_extension("json"), target.with_extension("json"));
            let _ = std::fs::copy(
                self.store.thumbnail_path(&old),
                self.store.thumbnail_path(&new),
            );
            *picture = new;
            Some(())
        };
        for (n, message) in fork.messages.iter_mut().enumerate() {
            if let Some(picture) = &mut message.picture {
                let _ = copy_picture(picture);
            }
            let attachments_dir = self.store.attachments_dir();
            for (m, file) in message.attachments.iter_mut().enumerate() {
                if let crate::store::AttachmentContent::Image(name) = &mut file.content {
                    let old = attachment_path(&attachments_dir, name);
                    let new_name = format!(
                        "{tag}-{n}-{m}.{}",
                        std::path::Path::new(name)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("png")
                    );
                    let new_path = attachments_dir.join(&new_name);
                    if let Some(parent) = new_path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::copy(&old, &new_path);
                    *name = new_name;
                }
            }
        }
        let id = fork.id.clone();
        let save_result = self.store.save(&fork);
        let mut new_chat = Chat::new(fork);
        if let Err(err) = save_result {
            new_chat.error = Some(format!("{err:#}").into());
        }
        self.chats.insert(0, new_chat);
        self.open_chat(Some(id), window, cx);
    }

    /// Bring the message list in line with the open chat after `id` changed.
    fn sync_rows(&mut self, id: &str, cx: &mut Context<Self>) {
        cx.notify();
        if self.current.as_deref() != Some(id) {
            return;
        }
        let count = self.current_chat().map_or(0, |c| c.data.messages.len());
        self.scroller.update(cx, |scroller, cx| {
            let shown = scroller.item_count();
            if count > shown {
                scroller.append(count - shown, cx);
            } else if count < shown {
                scroller.splice(count..shown, 0, cx);
            } else if count > 0 {
                scroller.remeasure_items(count - 1..count, cx);
            }
        });
    }

    /// The title bar, laid over the top of the sidebar and the panel: the
    /// sidebar buttons, which stay put, and the title of what the panel shows.
    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.page {
            Page::Settings => Some("Settings".to_string()),
            Page::Library => Some("Library".to_string()),
            Page::Chat => self.current_chat().map(|chat| chat.data.display_title()),
        };
        let padding = if cfg!(target_os = "macos") && !window.is_fullscreen() {
            TRAFFIC_LIGHTS_PADDING
        } else {
            TITLE_BAR_PADDING
        };
        let buttons_end = padding + START_CONTROLS_WIDTH + HEADER_BUTTONS_WIDTH;
        let panel_left = if self.sidebar_open {
            SIDEBAR_WIDTH
        } else {
            px(0.)
        };
        let left = (panel_left + px(16.)).max(buttons_end + px(8.));

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .child(
                TitleBar::new()
                    .h(HEADER_HEIGHT)
                    .pl(padding)
                    .border_0()
                    .bg(transparent_black())
                    .child(
                        h_flex()
                            .h_full()
                            .w(HEADER_BUTTONS_WIDTH)
                            .gap(px(2.))
                            .items_center()
                            .child(
                                icon_button("toggle-sidebar", LucideIcon::PanelLeft, cx)
                                    .tooltip_with_action(
                                        "Toggle sidebar",
                                        &ToggleSidebar,
                                        Some(KEY_CONTEXT),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        // Two quick clicks must not zoom the window.
                                        cx.stop_propagation();
                                        this.sidebar_open = !this.sidebar_open;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                icon_button("search-chats", LucideIcon::Search, cx)
                                    .tooltip_with_action(
                                        "Search chats and messages",
                                        &SearchChats,
                                        Some(KEY_CONTEXT),
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_search(window, cx)
                                    })),
                            ),
                    ),
            )
            // Laid over the bar, as only the window knows where the panel is.
            // The title takes no clicks, so the window still drags from here.
            .children(title.map(|title| {
                h_flex()
                    .absolute()
                    .top_0()
                    .h(HEADER_HEIGHT)
                    .left(left)
                    .right(END_CONTROLS_WIDTH + px(12.))
                    .gap(px(8.))
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .id("header-title")
                            .test_support()
                            .min_w_0()
                            .h(px(30.))
                            .items_center()
                            // Bare, as in a capsule it looks like a message.
                            .text_size(px(13.5))
                            .font_medium()
                            .text_color(cx.theme().sidebar_foreground)
                            .child(div().min_w_0().truncate().child(title)),
                    )
                    // The sidebar already has New chat; only show the header
                    // button when the sidebar is out of the way.
                    .when(!self.sidebar_open, |this| {
                        this.child(
                            icon_button("header-new-chat", LucideIcon::SquarePen, cx)
                                .tooltip_with_action("New chat", &NewChat, Some(KEY_CONTEXT))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_chat(None, window, cx)
                                })),
                        )
                    })
            }))
    }

    /// The chats that match the search, under a heading for each date group.
    fn render_history(&self, query: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut chats: Vec<&Chat> = self
            .chats
            .iter()
            .filter(|chat| chat_matches(&chat.data, query))
            .collect();
        chats.sort_by_key(|chat| {
            (
                std::cmp::Reverse(chat.data.pinned),
                std::cmp::Reverse(chat.data.updated_at),
            )
        });
        let now = now_millis();
        // Falls back to UTC if the system's time zone can't be told.
        let zone = TimeZone::system();
        let mut shown = None;
        let mut items = Vec::new();
        for chat in chats {
            let group = if chat.data.pinned {
                "Pinned"
            } else {
                DateGroup::of(chat.data.updated_at, now, &zone).label()
            };
            if shown != Some(group) {
                shown = Some(group);
                // The first one already has the line above it for distance.
                let space_above = if items.is_empty() { px(4.) } else { px(16.) };
                items.push(
                    div()
                        .id(group)
                        .test_support()
                        .flex_shrink_0()
                        .pt(space_above)
                        .pb(px(4.))
                        .px(ROW_PADDING)
                        .text_size(LABEL_SIZE)
                        .font_medium()
                        .text_color(cx.theme().muted_foreground)
                        .child(group)
                        .into_any_element(),
                );
            }
            items.push(self.render_row(chat, cx).into_any_element());
        }
        items
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let query = if self.search_open {
            query
        } else {
            String::new()
        };
        let items = self.render_history(&query, cx);
        let no_matches = items.is_empty() && !query.is_empty();
        let shortcut = Kbd::binding_for_action(&NewChat, Some(KEY_CONTEXT), window);
        let is_new = self.page == Page::Chat && self.current.is_none();
        let fade = linear_gradient(
            180.,
            linear_color_stop(cx.theme().sidebar.opacity(0.), 0.),
            linear_color_stop(cx.theme().sidebar, 1.),
        );

        v_flex()
            .w(SIDEBAR_WIDTH)
            .flex_shrink_0()
            .h_full()
            .bg(cx.theme().sidebar)
            .pt(HEADER_HEIGHT + px(6.))
            .px(px(10.))
            .pb(px(10.))
            .text_color(cx.theme().sidebar_foreground)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px(ROW_PADDING)
                    .pb(px(8.))
                    // The name starts where the labels of the rows below do.
                    .gap(px(7.))
                    .items_center()
                    .text_color(cx.theme().foreground)
                    .child(logo(18.))
                    .child(div().text_size(px(17.)).font_medium().child("Chat")),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .gap(px(2.))
                    .pb(px(8.))
                    .child(
                        nav_row("new-chat", LucideIcon::Plus, "New chat", is_new, cx)
                            .children(shortcut.map(|shortcut| {
                                div()
                                    .id("new-chat-shortcut")
                                    .test_support()
                                    .ml_auto()
                                    .flex_shrink_0()
                                    .text_size(LABEL_SIZE)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(shortcut.appearance(false))
                            }))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_chat(None, window, cx)),
                            ),
                    )
                    .child(
                        nav_row("open-models", LucideIcon::Boxes, "Models", false, cx).on_click(
                            cx.listener(|this, _, window, cx| this.open_models(false, window, cx)),
                        ),
                    )
                    .child(
                        nav_row(
                            "open-library",
                            LucideIcon::Images,
                            "Library",
                            self.page == Page::Library,
                            cx,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_library(window, cx)),
                        ),
                    ),
            )
            .child(div().pb(px(8.)).child(hairline(cx)))
            .when(self.search_open, |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .pb(px(8.))
                        .child(Input::new(&self.search).small().cleanable(true)),
                )
            })
            .when(no_matches, |this| {
                this.child(
                    div()
                        .pt(px(12.))
                        .px(px(10.))
                        .text_size(LABEL_SIZE)
                        .text_color(cx.theme().muted_foreground)
                        .child("No matching chats"),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .id("history")
                            .size_full()
                            .gap(px(2.))
                            .children(items)
                            .overflow_y_scrollbar(),
                    )
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(28.))
                            .bg(fade),
                    ),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .pt(px(4.))
                    .child(hairline(cx))
                    .child(
                        div()
                            .pt(px(4.))
                            .pb(px(2.))
                            .children(self.usage.map(|usage| self.render_usage_strip(usage, cx))),
                    )
                    .child(div().pb(px(4.)).child(hairline(cx)))
                    .child(
                        nav_row(
                            "open-settings",
                            LucideIcon::Settings,
                            "Settings",
                            self.page == Page::Settings,
                            cx,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)),
                        ),
                    ),
            )
    }

    fn render_usage_strip(&self, usage: Usage, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (app, content) = (cx.weak_entity(), cx.weak_entity());
        let trigger = Button::new("usage")
            .ghost()
            .w_full()
            .h(px(42.))
            .px(ROW_PADDING)
            .rounded(ButtonRounded::Size(px(12.)))
            .tooltip(format!(
                "In use on this computer · Memory {} · Click to manage loaded models",
                usage.memory_label()
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .child(usage_meter("CPU", usage.cpu_label(), usage.cpu_ratio(), cx))
                    .child(usage_meter(
                        "Memory",
                        format!("{}%", usage.memory_percent()),
                        usage.memory_ratio(),
                        cx,
                    )),
            );
        Popover::new("usage-popover")
            .anchor(Anchor::TopCenter)
            .arrow(true)
            .open(self.usage_open)
            .track_focus(&self.usage_focus)
            .w(USAGE_POPOVER_WIDTH)
            .p(px(12.))
            .rounded(px(18.))
            .trigger(trigger)
            .on_open_change(move |open, _, cx| {
                app.update(cx, |this, cx| this.set_usage_open(*open, cx))
                    .ok();
            })
            .content(move |_, _, cx| match content.upgrade() {
                Some(app) => app
                    .update(cx, |this, cx| this.render_usage_popover(cx))
                    .into_any_element(),
                None => div().into_any_element(),
            })
    }

    fn render_usage_popover(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let rows: Vec<AnyElement> = match (&self.running, &self.usage_error) {
            (_, Some(error)) => vec![
                div()
                    .text_size(px(12.5))
                    .text_color(cx.theme().danger)
                    .child(error.clone())
                    .into_any_element(),
            ],
            (None, _) => vec![
                h_flex()
                    .gap(px(8.))
                    .text_size(px(12.5))
                    .text_color(muted)
                    .child(Spinner::new().xsmall())
                    .child("Checking loaded models…")
                    .into_any_element(),
            ],
            (Some(running), _) if running.is_empty() => vec![
                div()
                    .text_size(px(12.5))
                    .text_color(muted)
                    .child("No chat models are loaded. The next message loads one.")
                    .into_any_element(),
            ],
            (Some(running), _) => running
                .iter()
                .map(|model| {
                    let name = display_name(&model.name);
                    let bytes = if model.size_vram > 0 {
                        model.size_vram
                    } else {
                        model.size
                    };
                    let detail = if bytes > 0 {
                        images::bytes_label(bytes)
                    } else {
                        String::new()
                    };
                    let is_unloading = self.unloading.contains(&model.name);
                    let key = model.name.clone();
                    let app = self.this.clone();
                    h_flex()
                        .id(SharedString::from(format!("running-{}", model.name)))
                        .test_support()
                        .gap(px(8.))
                        .items_center()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().font_medium().child(name))
                                .when(!detail.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(muted)
                                            .child(format!("{detail} in memory")),
                                    )
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("unload-{}", model.name)))
                                .small()
                                .outline()
                                .label(if is_unloading {
                                    "Unloading…"
                                } else {
                                    "Unload"
                                })
                                .disabled(is_unloading)
                                .on_click(move |_, _, cx| {
                                    app.update(cx, |this, cx| this.unload_model(key.clone(), cx))
                                        .ok();
                                }),
                        )
                        .into_any_element()
                })
                .collect(),
        };
        v_flex()
            .id("usage-popover-content")
            .gap(px(10.))
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_medium()
                            .text_color(muted)
                            .child("Models in memory"),
                    )
                    .child(div().text_size(px(15.)).font_medium().child("Ollama")),
            )
            .child(v_flex().gap(px(8.)).children(rows))
            .child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(muted)
                    .child("Unloading frees memory now. The next message loads the model again."),
            )
    }

    fn render_row(&self, chat: &Chat, cx: &mut Context<Self>) -> impl IntoElement {
        let id = chat.data.id.clone();
        let title = chat.data.display_title();
        let is_active = self.current.as_ref() == Some(&id) && self.page == Page::Chat;
        let is_renaming = self.renaming.as_deref() == Some(id.as_str());
        let kind = ChatKind::of(&chat.data);
        let pinned = chat.data.pinned;
        let app = self.this.clone();
        row(SharedString::from(format!("chat-{id}")))
            .group("chat-row")
            .role(gpui_kit::Role::Button)
            .aria_label(title.clone())
            .map(|this| {
                if is_active {
                    this.bg(ACTIVE_ROW.bg(cx)).text_color(cx.theme().foreground)
                } else {
                    this.hover(|this| this.bg(HOVERED_ROW.bg(cx)))
                }
            })
            .child(
                // A margin rather than a gap, which the actions would also get
                // while they take no room.
                Icon::new(kind.icon())
                    .size(px(16.))
                    .mr(px(9.))
                    .flex_shrink_0()
                    .text_color(if is_active {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    }),
            )
            .when(is_renaming, |this| {
                this.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.rename).small().cleanable(false)),
                )
            })
            .when(!is_renaming, |this| {
                this.child(
                    div()
                        .id("chat-title")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(pinned, |this| this.font_medium())
                        .child(title.clone()),
                )
            })
            .when(chat.reply.is_some(), |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .ml(px(8.))
                        .child(Spinner::new().xsmall()),
                )
            })
            .when(!is_renaming, |this| {
                this.child(
                    // Takes no room until hovered, then the title makes way.
                    div()
                        .id("chat-actions-slot")
                        .flex()
                        .justify_end()
                        .flex_shrink_0()
                        .w_0()
                        .overflow_hidden()
                        .group_hover("chat-row", |this| this.w(px(28.)).mr(px(-4.)))
                        .child(
                            Button::new(SharedString::from(format!("chat-menu-{id}")))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(LucideIcon::Ellipsis))
                                .tooltip("Chat actions")
                                .dropdown_menu_with_anchor(Anchor::TopRight, {
                                    let app = app.clone();
                                    let menu_id = id.clone();
                                    move |menu, _, _| {
                                        let rename_app = app.clone();
                                        let rename_id = menu_id.clone();
                                        let pin_app = app.clone();
                                        let pin_id = menu_id.clone();
                                        let delete_app = app.clone();
                                        let delete_id = menu_id.clone();
                                        menu.item(PopupMenuItem::new("Rename").on_click(
                                            move |_, window, cx| {
                                                rename_app
                                                    .update(cx, |this, cx| {
                                                        this.start_rename(
                                                            rename_id.clone(),
                                                            window,
                                                            cx,
                                                        )
                                                    })
                                                    .ok();
                                            },
                                        ))
                                        .item(
                                            PopupMenuItem::new(if pinned {
                                                "Unpin from top"
                                            } else {
                                                "Pin to top"
                                            })
                                            .on_click(move |_, _, cx| {
                                                pin_app
                                                    .update(cx, |this, cx| {
                                                        this.toggle_pin(&pin_id, cx)
                                                    })
                                                    .ok();
                                            }),
                                        )
                                        .item(
                                            PopupMenuItem::new("Delete").on_click(
                                                move |_, window, cx| {
                                                    delete_app
                                                        .update(cx, |this, cx| {
                                                            this.confirm_delete(
                                                                delete_id.clone(),
                                                                window,
                                                                cx,
                                                            )
                                                        })
                                                        .ok();
                                                },
                                            ),
                                        )
                                    }
                                }),
                        ),
                )
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count() >= 2 {
                        this.start_rename(id.clone(), window, cx);
                    } else {
                        this.open_chat(Some(id.clone()), window, cx);
                    }
                }
            }))
    }

    /// `actions` has the focus while one of the message's buttons does.
    fn render_message(
        &self,
        ix: usize,
        actions: &FocusHandle,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let Some(chat) = self.current_chat() else {
            return Empty.into_any_element();
        };
        let Some(message) = chat.data.messages.get(ix) else {
            return Empty.into_any_element();
        };
        let id = SharedString::from(format!("{}-{ix}", chat.data.id));
        let is_streaming = chat.reply.is_some() && ix + 1 == chat.data.messages.len();
        let can_act = chat.reply.is_none();
        let is_last = ix + 1 == chat.data.messages.len();
        let app = self.this.clone();
        let muted = cx.theme().muted_foreground;
        let group = SharedString::from(format!("message-{id}"));
        // Only the latest message always shows what can be done with it. The
        // others keep the room for it, so that nothing moves on hover.
        let shows_actions =
            is_last || window.last_input_was_keyboard() && actions.contains_focused(window, cx);
        let action_row = || {
            h_flex()
                .id(SharedString::from(format!("actions-{id}")))
                .test_support()
                .track_focus(actions)
                .gap(px(2.))
                .items_center()
                .when(!shows_actions, |this| {
                    this.opacity(0.)
                        .group_hover(group.clone(), |this| this.opacity(1.))
                })
        };

        let action_button = |key: &str, icon: LucideIcon| {
            Button::new(SharedString::from(format!("{key}-{id}")))
                .ghost()
                .xsmall()
                .icon(Icon::new(icon).size(px(14.)).text_color(muted))
        };

        let body = match message.role {
            Role::User => {
                let copy = CopyButton::new(
                    SharedString::from(format!("copy-{id}")),
                    message.content.clone(),
                );
                let edit = {
                    let app = app.clone();
                    action_button("edit-message", LucideIcon::Pencil)
                        .tooltip("Edit & resend")
                        .on_click(move |_, window, cx| {
                            app.update(cx, |this, cx| this.edit_message(ix, window, cx))
                                .ok();
                        })
                };
                let fork = {
                    let app = app.clone();
                    action_button("fork-message", LucideIcon::GitFork)
                        .tooltip("Fork chat from here")
                        .on_click(move |_, window, cx| {
                            app.update(cx, |this, cx| this.fork_chat(ix, window, cx))
                                .ok();
                        })
                };
                let delete = {
                    let app = app.clone();
                    action_button("delete-message", LucideIcon::Trash)
                        .tooltip("Delete message")
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| this.delete_message(ix, cx)).ok();
                        })
                };
                v_flex()
                    .items_end()
                    .gap(px(4.))
                    .children(self.render_sent(&id, &message.attachments, cx))
                    .when(!message.content.is_empty(), |this| {
                        this.child(
                            div()
                                .max_w(relative(0.8))
                                .px(px(16.))
                                .py(px(9.))
                                .rounded(px(20.))
                                .border_1()
                                .border_color(BUBBLE.border(cx))
                                .bg(BUBBLE.bg(cx))
                                .child(SelectableText::new(id.clone(), message.content.clone())),
                        )
                        .child(
                            action_row()
                                .mr(px(-4.))
                                .child(copy)
                                .when(can_act, |this| this.child(edit).child(fork).child(delete)),
                        )
                    })
            }
            Role::Assistant => {
                let model_key = message.model.as_deref().unwrap_or(&chat.data.model);
                let model_name = display_name(model_key);
                let stats = message.stats;
                let metric_label = match stats.and_then(|stats| stats.label()) {
                    Some(label) => format!("{model_name} · {label}"),
                    None => model_name,
                };
                let breakdown: Vec<(String, String)> = stats
                    .map(|stats| {
                        stats
                            .breakdown()
                            .into_iter()
                            .map(|(label, value)| (label.to_string(), value))
                            .collect()
                    })
                    .unwrap_or_default();
                let choices: Vec<(String, String)> = self
                    .model_list
                    .iter()
                    .map(|model| (model.name.clone(), display_name(&model.name)))
                    .collect();
                let copy = CopyButton::new(
                    SharedString::from(format!("copy-{id}")),
                    message.content.clone(),
                );
                let regenerate = {
                    let app = app.clone();
                    action_button("regenerate-message", LucideIcon::RotateCw)
                        .tooltip("Regenerate")
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| this.regenerate(ix, None, cx))
                                .ok();
                        })
                };
                let regenerate_menu = {
                    let app = app.clone();
                    let choices = choices.clone();
                    let current = model_key.to_string();
                    action_button("regenerate-menu", LucideIcon::ChevronDown)
                        .tooltip("Regenerate with another model")
                        .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                            choices.iter().fold(menu, |menu, (key, name)| {
                                let app = app.clone();
                                let key = key.clone();
                                let name = name.clone();
                                menu.item(
                                    PopupMenuItem::new(name).checked(*key == current).on_click(
                                        move |_, _, cx| {
                                            app.update(cx, |this, cx| {
                                                this.regenerate(ix, Some(key.clone()), cx)
                                            })
                                            .ok();
                                        },
                                    ),
                                )
                            })
                        })
                };
                let fork = {
                    let app = app.clone();
                    action_button("fork-message", LucideIcon::GitFork)
                        .tooltip("Fork chat from here")
                        .on_click(move |_, window, cx| {
                            app.update(cx, |this, cx| this.fork_chat(ix, window, cx))
                                .ok();
                        })
                };
                let delete = {
                    let app = app.clone();
                    action_button("delete-message", LucideIcon::Trash)
                        .tooltip("Delete message")
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| this.delete_message(ix, cx)).ok();
                        })
                };
                let metrics = {
                    let rows = breakdown;
                    action_row()
                        .child(copy)
                        .when(can_act && is_last, |this| {
                            this.child(regenerate)
                                .when(!choices.is_empty(), |this| this.child(regenerate_menu))
                        })
                        .when(can_act, |this| this.child(fork).child(delete))
                        .child(
                            div()
                                .id(SharedString::from(format!("stats-{id}")))
                                .test_support()
                                .ml(px(4.))
                                .text_size(LABEL_SIZE)
                                .text_color(muted)
                                .child(metric_label)
                                .when(!rows.is_empty(), |this| {
                                    this.tooltip(move |window, cx| {
                                        let rows = rows.clone();
                                        Tooltip::element(move |_, _| {
                                            v_flex()
                                                .min_w(px(190.))
                                                .gap(px(4.))
                                                .child(div().font_medium().child("Response timing"))
                                                .children(rows.iter().map(|(label, value)| {
                                                    h_flex()
                                                        .justify_between()
                                                        .gap(px(18.))
                                                        .text_size(px(12.))
                                                        .child(
                                                            div()
                                                                .text_color(muted)
                                                                .child(label.clone()),
                                                        )
                                                        .child(value.clone())
                                                }))
                                        })
                                        .build(window, cx)
                                    })
                                }),
                        )
                };
                v_flex()
                    .px(px(8.))
                    .gap(px(10.))
                    .children(message.searches.iter().enumerate().map(|(n, search)| {
                        render_search(SharedString::from(format!("search-{id}-{n}")), search, cx)
                    }))
                    .when(!message.content.is_empty(), |this| {
                        this.child(markdown::reply(id.clone(), message.content.clone(), cx))
                    })
                    .children(
                        message
                            .picture
                            .as_ref()
                            .map(|picture| self.render_picture(&id, &chat.data.id, picture, cx)),
                    )
                    .children(
                        chat.drawing
                            .as_ref()
                            .filter(|_| is_streaming)
                            .map(|drawing| render_drawing(&id, drawing, cx)),
                    )
                    .when(
                        is_streaming
                            && chat.drawing.is_none()
                            && (message.content.is_empty() || chat.searching.is_some()),
                        |this| {
                            let status = match &chat.searching {
                                Some(query) => format!("Searching the web for “{query}”…").into(),
                                None => SharedString::from("Thinking…"),
                            };
                            this.child(
                                h_flex()
                                    .gap(px(8.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(Spinner::new().small())
                                    .child(div().min_w_0().truncate().child(status)),
                            )
                        },
                    )
                    .when(!is_streaming && message.picture.is_none(), |this| {
                        this.child(h_flex().ml(px(-4.)).items_center().child(metrics))
                    })
            }
        };
        h_flex()
            .w_full()
            .justify_center()
            // The same as around the prompt, to line up in a narrow window.
            .px(px(20.))
            .child(
                body.id(group.clone())
                    .test_support()
                    .group(group)
                    .w_full()
                    .max_w(CONTENT_WIDTH),
            )
            .into_any_element()
    }

    /// A finished picture, and what can be done with it.
    fn render_picture(
        &self,
        id: &SharedString,
        chat: &str,
        picture: &Picture,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let path = self.store.picture_path(picture);
        let button =
            |name: &str, icon| icon_button(SharedString::from(format!("{name}-{id}")), icon, cx);
        let muted = cx.theme().muted;
        let muted_foreground = cx.theme().muted_foreground;
        v_flex()
            .gap(px(10.))
            .child(
                img(path.clone())
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || {
                        h_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .rounded(px(24.))
                            .bg(muted)
                            .text_color(muted_foreground)
                            .child("This image is no longer on disk")
                            .into_any_element()
                    })
                    .id(SharedString::from(format!("picture-{id}")))
                    .test_support()
                    .map(|this| frame(this, Shape::of(picture))),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        h_flex()
                            .h(px(30.))
                            .px(px(12.))
                            .mr(px(4.))
                            .items_center()
                            .rounded_full()
                            .bg(muted)
                            .text_size(LABEL_SIZE)
                            .text_color(cx.theme().sidebar_foreground)
                            .child(picture.label()),
                    )
                    .child(
                        button("copy", LucideIcon::Copy)
                            .tooltip("Copy image")
                            .on_click({
                                let path = path.clone();
                                move |_, _, cx| {
                                    if let Ok(bytes) = std::fs::read(&path) {
                                        let image = Image::from_bytes(ImageFormat::Png, bytes);
                                        cx.write_to_clipboard(ClipboardItem::new_image(&image));
                                    }
                                }
                            }),
                    )
                    .child(
                        button("save", LucideIcon::ArrowDownToLine)
                            .tooltip("Save as…")
                            .on_click({
                                let (path, chat) = (path.clone(), chat.to_string());
                                let app = self.this.clone();
                                move |_, _, cx| {
                                    app.update(cx, |this, cx| {
                                        this.export_picture(chat.clone(), path.clone(), cx)
                                    })
                                    .ok();
                                }
                            }),
                    )
                    .child(
                        button("reveal", LucideIcon::Folder)
                            .tooltip(if cfg!(target_os = "macos") {
                                "Show in Finder"
                            } else {
                                "Show in folder"
                            })
                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                    ),
            )
    }

    fn render_messages(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let app = cx.entity();
        MessageScroller::new("messages", self.scroller.clone(), move |ix, window, cx| {
            let actions = window
                .use_keyed_state(("message-actions", ix), cx, |_, cx| {
                    cx.focus_handle().tab_stop(false)
                })
                .read(cx)
                .clone();
            app.read(cx).render_message(ix, &actions, window, cx)
        })
        .with_list_style(StyleRefinement::default().pt(px(28.)).pb(px(16.)))
        .flex_1()
        .min_h_0()
    }

    /// A new chat: a greeting, or what is wrong with Ollama.
    fn render_new_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_models = self.selected.is_some();
        let (title, detail): (&str, SharedString) = match (&self.models, self.image_model()) {
            (Models::Failed(error), Some(_)) => (
                "What will you create?",
                format!("Only image models are available. {error}").into(),
            ),
            (_, Some(model)) if !self.installed.contains(&model) => (
                "What will you create?",
                format!(
                    "Download {} once ({}), then create on this Mac, even offline.",
                    model.name,
                    model.size_label()
                )
                .into(),
            ),
            (_, Some(_)) => (
                "What will you create?",
                "Pick a style, then describe your idea below.".into(),
            ),
            (Models::Loading, None) => ("Connecting to Ollama…", "".into()),
            (Models::Failed(_), None) => ("Ollama isn’t available", OLLAMA_NEEDED.into()),
            (Models::Ready, None) if !has_models => ("No models installed", MODEL_NEEDED.into()),
            (Models::Ready, None) if self.studio.is_some() => (
                "What’s on your mind?",
                "Ask anything, or pick an image model to create a picture.".into(),
            ),
            (Models::Ready, None) => ("What’s on your mind?", "Ask anything below.".into()),
        };
        // Someone here to make images can do without a chat model.
        let help = match &self.models {
            Models::Ready if has_models => None,
            _ => self.render_ollama_help(["get-ollama", "copy-pull", "retry-models"], cx),
        };
        // With an image model picked, the text above already has the error.
        let error = match &self.models {
            Models::Failed(error) if self.image_model().is_none() => Some(error.clone()),
            _ => None,
        };
        // In a window too short for it, this gives way before the prompt does.
        v_flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .px(px(24.))
            .text_center()
            .child(
                div()
                    .font_family(DISPLAY_FONT)
                    .text_size(px(38.))
                    .line_height(px(46.))
                    .child(title),
            )
            .when(!detail.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(15.))
                        .text_color(cx.theme().muted_foreground)
                        .child(detail),
                )
            })
            .children(help)
            .children(error.map(|error| {
                div()
                    .text_size(px(12.5))
                    .text_color(cx.theme().muted_foreground)
                    .child(error)
            }))
    }

    /// The next step towards a first chat model, if there are none: getting
    /// Ollama, or else a model for it. The ids are for the download button, the
    /// copy button and the retry button.
    fn render_ollama_help(
        &self,
        [get, copy, retry]: [&'static str; 3],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let failed = match &self.models {
            Models::Failed(_) => true,
            Models::Ready if self.model_list.is_empty() => false,
            _ => return None,
        };
        let step = if failed {
            chip(get, LucideIcon::Download, "Get Ollama", false, cx)
                .on_click(|_, _, cx| cx.open_url(OLLAMA_DOWNLOAD))
                .into_any_element()
        } else {
            h_flex()
                .flex_shrink_0()
                .h(px(32.))
                .pl(px(12.))
                .pr(px(6.))
                .gap(px(6.))
                .items_center()
                .rounded(px(16.))
                .bg(cx.theme().secondary)
                .text_color(cx.theme().foreground)
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(12.5))
                        .child(PULL_COMMAND),
                )
                .child(
                    Clipboard::new(copy)
                        .xsmall()
                        .tooltip("Copy")
                        .value(PULL_COMMAND),
                )
                .into_any_element()
        };
        let row = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .gap(px(8.))
            .my(px(4.))
            .items_center()
            .child(step)
            .child(
                chip(retry, LucideIcon::RotateCw, "Try again", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.load_models(cx))),
            );
        Some(row.into_any_element())
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let images: SharedString = match &self.studio {
            Some(studio) => format!(
                "Ready. Models are kept in {}, and an image goes when its chat is deleted.",
                studio.models_dir().display()
            )
            .into(),
            None => IMAGES_NEEDED.into(),
        };
        let data_dir = self.store.dir().display().to_string();
        let (status, status_color): (SharedString, _) = match (&self.settings_status, &self.models)
        {
            (Some(SettingsStatus::Failed(error)), _) => (error.clone(), cx.theme().danger),
            (Some(SettingsStatus::Saved), Models::Ready) => {
                ("Saved. Connected to Ollama.".into(), cx.theme().success)
            }
            (_, Models::Loading) => ("Connecting to Ollama…".into(), muted),
            (_, Models::Ready) => ("Connected to Ollama.".into(), cx.theme().success),
            (_, Models::Failed(error)) => (error.clone(), cx.theme().danger),
        };

        v_flex()
            .id("settings-page")
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(640.))
                    .mx_auto()
                    .px(px(24.))
                    .py(px(32.))
                    .gap(px(20.))
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .font_family(DISPLAY_FONT)
                                    .text_size(px(30.))
                                    .line_height(px(38.))
                                    .child("Settings"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(muted)
                                    .child("Connection and storage."),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap(px(10.))
                            .p(px(20.))
                            .rounded(px(24.))
                            .bg(cx.theme().muted)
                            .child(
                                div()
                                    .text_size(LABEL_SIZE)
                                    .font_medium()
                                    .text_color(muted)
                                    .child("Connection"),
                            )
                            .child(
                                v_flex()
                                    .gap(px(2.))
                                    .child(div().text_size(px(14.)).font_medium().child("Ollama host"))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .line_height(px(18.))
                                            .text_color(muted)
                                            .child(
                                                "Where Ollama listens. Plain HTTP only, for example 127.0.0.1:11434.",
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&self.settings_host).small().cleanable(true),
                                        ),
                                    )
                                    .child(
                                        Button::new("save-settings")
                                            .small()
                                            .primary()
                                            .label("Save")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save_settings(window, cx)
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .text_size(px(12.5))
                                    .text_color(status_color)
                                    .child(status),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap(px(10.))
                            .p(px(20.))
                            .rounded(px(24.))
                            .bg(cx.theme().muted)
                            .child(
                                div()
                                    .text_size(LABEL_SIZE)
                                    .font_medium()
                                    .text_color(muted)
                                    .child("Storage"),
                            )
                            .child(
                                v_flex()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_medium()
                                            .child("Chats folder"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .line_height(px(18.))
                                            .text_color(muted)
                                            .child(
                                                "Every chat is saved here as a JSON file.",
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(12.))
                                    .bg(cx.theme().background)
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(px(12.))
                                    .child(data_dir),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap(px(10.))
                            .p(px(20.))
                            .rounded(px(24.))
                            .bg(cx.theme().muted)
                            .child(
                                div()
                                    .text_size(LABEL_SIZE)
                                    .font_medium()
                                    .text_color(muted)
                                    .child("Images"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(muted)
                                    .child(images),
                            )
                            .when(self.studio.is_none(), |this| {
                                this.child(
                                    h_flex().child(image_setup_button("settings-image-setup", cx)),
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .gap(px(6.))
                            .p(px(20.))
                            .rounded(px(24.))
                            .bg(cx.theme().muted)
                            .child(
                                div()
                                    .text_size(LABEL_SIZE)
                                    .font_medium()
                                    .text_color(muted)
                                    .child("About"),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_medium()
                                    .child(format!("Chat {}", env!("CARGO_PKG_VERSION"))),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(muted)
                                    .child("A small desktop app for chatting with local models and making images."),
                            ),
                    ),
            )
    }

    fn render_error(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let chat = self.current_chat()?;
        let error = chat.error.clone()?;
        let id = chat.data.id.clone();
        // Only an unanswered message can be sent again.
        let can_retry = chat.reply.is_none()
            && chat
                .data
                .messages
                .last()
                .is_some_and(|m| m.role == Role::User);
        Some(
            h_flex()
                .gap_3()
                .px_3()
                .py_2()
                .text_sm()
                .rounded(px(16.))
                .border_1()
                .border_color(cx.theme().danger)
                .child(Icon::new(IconName::TriangleAlert).text_color(cx.theme().danger))
                .child(div().flex_1().min_w_0().child(error))
                .when(can_retry, |this| {
                    this.child(
                        Button::new("retry-reply")
                            .small()
                            .outline()
                            .label("Retry")
                            .on_click(cx.listener(move |this, _, _, cx| this.start_reply(&id, cx))),
                    )
                }),
        )
    }

    /// What an image model can be told besides the prompt.
    fn render_image_options(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let app = cx.weak_entity();
        let style = self.style;
        let shape = self.shape;
        let shape_icon = |shape| match shape {
            Shape::Square => LucideIcon::Square,
            Shape::Landscape => LucideIcon::RectangleHorizontal,
            Shape::Portrait => LucideIcon::RectangleVertical,
        };
        let styles = chip(
            "image-style",
            LucideIcon::Palette,
            style.map_or("Style", |style| style.name),
            style.is_some(),
            cx,
        )
        .dropdown_menu_with_anchor(Anchor::BottomLeft, {
            let app = app.clone();
            move |menu, _, _| {
                let choices = STYLES.iter().map(Some);
                choices.chain([None]).fold(menu, |menu, choice| {
                    let app = app.clone();
                    let name = choice.map_or("No style", |style| style.name);
                    menu.item(PopupMenuItem::new(name).checked(choice == style).on_click(
                        move |_, window, cx| {
                            app.update(cx, |this, cx| {
                                this.style = choice;
                                this.input.update(cx, |input, cx| input.focus(window, cx));
                                cx.notify();
                            })
                            .ok();
                        },
                    ))
                })
            }
        });
        let shapes = chip("image-shape", shape_icon(shape), shape.name(), false, cx)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                Shape::ALL.into_iter().fold(menu, |menu, choice| {
                    let app = app.clone();
                    let (width, height) = choice.size();
                    let label = format!("{} · {width} × {height}", choice.name());
                    menu.item(PopupMenuItem::new(label).checked(choice == shape).on_click(
                        move |_, window, cx| {
                            app.update(cx, |this, cx| {
                                this.shape = choice;
                                this.input.update(cx, |input, cx| input.focus(window, cx));
                                cx.notify();
                            })
                            .ok();
                        },
                    ))
                })
            });
        let mut options = vec![styles.into_any_element(), shapes.into_any_element()];
        // Attached images are what is changed, if there are any.
        if self.editable_picture().is_some() && self.drafts.is_empty() {
            let edit = chip(
                "edit-last",
                LucideIcon::WandSparkles,
                "Edit last image",
                self.edit_last,
                cx,
            )
            .tooltip(if self.edit_last {
                "Your prompt changes the last image. Click to start a new one."
            } else {
                "Your prompt makes a new image. Click to change the last one."
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.edit_last = !this.edit_last;
                cx.notify();
            }));
            options.push(edit.into_any_element());
        }
        options
    }

    /// The model being downloaded, or why that failed.
    fn render_download(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = || {
            h_flex()
                .id("download")
                .test_support()
                .gap(px(12.))
                .px(px(16.))
                .py(px(10.))
                .items_center()
                .rounded(px(16.))
                .bg(cx.theme().muted)
                .text_size(px(13.))
        };
        if let Some((_, error)) = &self.download_error {
            return Some(
                card()
                    .child(Icon::new(IconName::TriangleAlert).text_color(cx.theme().danger))
                    .child(div().flex_1().min_w_0().child(error.clone()))
                    .into_any_element(),
            );
        }
        let download = self.download.as_ref()?;
        let percent = download.progress.fraction.unwrap_or_default() * 100.;
        Some(
            card()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.))
                        .child(div().truncate().child(format!(
                            "Downloading {} · {percent:.0}% of {}",
                            download.model.name,
                            download.model.size_label()
                        )))
                        .child(ProgressBar::new("download-progress").value(percent)),
                )
                .child(
                    chip("cancel-download", LucideIcon::X, "Cancel", false, cx)
                        .tooltip("What has arrived is kept for the next try")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.download = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_composer(&self, cx: &mut Context<Self>) -> Div {
        let image_model = self.image_model();
        let missing = image_model.filter(|model| !self.installed.contains(model));
        let action = if self.is_replying() {
            chip("stop", LucideIcon::Square, "Stop", false, cx)
                .h(px(38.))
                .rounded(ButtonRounded::Size(px(19.)))
                .tooltip_with_action("Stop", &StopGenerating, Some(KEY_CONTEXT))
                .on_click(cx.listener(|this, _, _, cx| this.stop_reply(cx)))
        } else if let Some(model) = missing {
            let is_free = self.download.is_none();
            main_button(
                "download-model",
                LucideIcon::Download,
                "Download",
                is_free,
                cx,
            )
            .disabled(!is_free)
            .on_click(cx.listener(move |this, _, _, cx| this.start_download(model, cx)))
        } else {
            let can_send = self.can_send(cx);
            let (icon, label) = match image_model {
                Some(_) => (LucideIcon::Sparkle, "Generate"),
                None => (LucideIcon::ArrowUp, "Send"),
            };
            main_button("send", icon, label, can_send, cx)
                .disabled(!can_send)
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        let options = match image_model {
            Some(_) => self.render_image_options(cx),
            None => Vec::new(),
        };
        let context = self
            .context_usage(cx)
            .map(|(percent, label, tokens, limit, known)| {
                let rounded = percent.round() as u32;
                let shown = if tokens > 0 && rounded == 0 {
                    "<1%".to_string()
                } else {
                    format!("{rounded}%")
                };
                let color: Hsla = if percent > 90. {
                    cx.theme().danger
                } else if percent > 75. {
                    if cx.theme().is_dark() {
                        rgb(0xfbbf24).into()
                    } else {
                        rgb(0xc2670a).into()
                    }
                } else {
                    cx.theme().primary
                };
                h_flex()
                    .id("context-usage")
                    .test_support()
                    .flex_shrink_0()
                    .h(px(26.))
                    .px(px(4.))
                    .gap(px(6.))
                    .items_center()
                    .rounded_full()
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .cursor_pointer()
                    .tooltip(move |window, cx| {
                        let note = if known {
                            format!("About {tokens} of {limit} tokens of context used (estimated)")
                        } else {
                            format!(
                                "About {tokens} tokens used, against Ollama's default {limit}. \
                             Click to check this model's real limit."
                            )
                        };
                        Tooltip::new(note).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.wants_facts = true;
                        this.describe_models(cx);
                        cx.notify();
                    }))
                    .child(
                        ProgressCircle::new("context-ring")
                            .value(percent)
                            .with_size(px(14.))
                            .color(color),
                    )
                    .child(format!("{shown} of {label}"))
                    .into_any_element()
            });
        let controls = h_flex()
            .flex_shrink_0()
            // The options get a line of their own where there is no room.
            .flex_wrap()
            .items_end()
            .gap(px(8.))
            .child(
                h_flex()
                    .flex_grow(1.)
                    .max_w_full()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    // Centred on the taller button beside them.
                    .pb(px(3.))
                    .children(self.render_attach_button(cx))
                    .when(image_model.is_none(), |this| {
                        this.child(self.render_prompt_settings(cx))
                            .children(context)
                    })
                    .children(options),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .ml_auto()
                    .h(px(38.))
                    .gap(px(10.))
                    .items_center()
                    .child(self.render_picker(cx))
                    .child(action),
            );

        v_flex()
            .flex_shrink_0()
            .items_center()
            .px(px(20.))
            .pb(px(18.))
            .pt(px(8.))
            .child(
                v_flex()
                    .w_full()
                    .max_w(COMPOSER_WIDTH)
                    .gap(px(8.))
                    .children(self.render_error(cx))
                    .children(self.render_download(cx))
                    .child(
                        v_flex()
                            .id("composer")
                            .test_support()
                            .gap(px(4.))
                            .px(px(12.))
                            .pt(px(10.))
                            .pb(px(8.))
                            .rounded(px(26.))
                            .border_1()
                            .border_color(COMPOSER.border(cx))
                            .bg(COMPOSER.bg(cx))
                            .children(self.render_drafts(cx))
                            .child(
                                Textarea::new(&self.input)
                                    .appearance(false)
                                    .text_size(px(16.)),
                            )
                            .child(controls),
                    ),
            )
    }

    fn render_prompt_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (app, content) = (cx.weak_entity(), cx.weak_entity());
        let trigger = icon_button("prompt-settings", LucideIcon::SlidersHorizontal, cx)
            .with_size(px(26.))
            .tooltip("Prompt settings: temperature, thinking and system prompt");
        Popover::new("prompt-settings-popover")
            .anchor(Anchor::BottomLeft)
            .arrow(true)
            .open(self.options_open)
            .track_focus(&self.options_focus)
            .w(px(300.))
            .p(px(14.))
            .rounded(px(18.))
            .trigger(trigger)
            .on_open_change(move |open, _, cx| {
                app.update(cx, |this, cx| this.set_options_open(*open, cx))
                    .ok();
            })
            .content(move |_, _, cx| match content.upgrade() {
                Some(app) => app
                    .update(cx, |this, cx| this.render_prompt_settings_popover(cx))
                    .into_any_element(),
                None => div().into_any_element(),
            })
    }

    fn render_prompt_settings_popover(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let thinking_label = match self.thinking {
            None => "Auto",
            Some(true) => "On",
            Some(false) => "Off",
        };
        v_flex()
            .id("prompt-settings-content")
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_medium()
                    .text_color(muted)
                    .child("Prompt settings"),
            )
            .child(
                v_flex()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_medium()
                            .child("System prompt"),
                    )
                    .child(Input::new(&self.system_prompt).small().cleanable(true)),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .child(div().text_size(px(13.)).font_medium().child("Temperature"))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(muted)
                                    .child("Lower is more focused"),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                Button::new("temperature-down")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(LucideIcon::Minus).size(px(14.)))
                                    .tooltip("Lower temperature")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.temperature =
                                            (((this.temperature - 0.1) * 10.).round() / 10.)
                                                .clamp(0., 1.5);
                                        this.persist_prompt_options(cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("temperature-value")
                                    .test_support()
                                    .w(px(32.))
                                    .text_center()
                                    .text_size(px(13.))
                                    .font_medium()
                                    .child(format!("{:.1}", self.temperature)),
                            )
                            .child(
                                Button::new("temperature-up")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(LucideIcon::Plus).size(px(14.)))
                                    .tooltip("Raise temperature")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.temperature =
                                            (((this.temperature + 0.1) * 10.).round() / 10.)
                                                .clamp(0., 1.5);
                                        this.persist_prompt_options(cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .child(div().text_size(px(13.)).font_medium().child("Thinking"))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(muted)
                                    .child("Let reasoning models think first"),
                            ),
                    )
                    .child(
                        chip(
                            "thinking-toggle",
                            LucideIcon::Brain,
                            thinking_label,
                            self.thinking.is_some(),
                            cx,
                        )
                        .h(px(28.))
                        .px(px(10.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.thinking = match this.thinking {
                                None => Some(true),
                                Some(true) => Some(false),
                                Some(false) => None,
                            };
                            this.persist_prompt_options(cx);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("reset-prompt-settings")
                        .ghost()
                        .small()
                        .label("Reset")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.temperature = 0.7;
                            this.thinking = None;
                            this.system_prompt
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.persist_prompt_options(cx);
                            cx.notify();
                        })),
                ),
            )
    }
}

/// The size and corners of a picture in a chat. It shrinks in a narrow window.
fn frame<E: Styled>(element: E, shape: Shape) -> E {
    let (width, height) = shape.size();
    let ratio = width as f32 / height as f32;
    element
        .w(px(PICTURE_SIZE * ratio.max(1.)))
        .max_w_full()
        .aspect_ratio(ratio)
        .rounded(px(24.))
}

/// Opens the steps for setting up image generation.
fn image_setup_button(id: &'static str, cx: &App) -> Button {
    chip(id, LucideIcon::ExternalLink, "How to set up", false, cx)
        .on_click(|_, _, cx| cx.open_url(IMAGE_SETUP))
}

/// Holds a picture's place while it is made, under how far along it is.
fn render_drawing(id: &SharedString, drawing: &Drawing, cx: &App) -> impl IntoElement + use<> {
    let progress = &drawing.progress;
    let percent = progress.fraction.map(|f| format!("{:.0}%", f * 100.));
    v_flex()
        .id(SharedString::from(format!("drawing-{id}")))
        .test_support()
        .gap(px(12.))
        .child(
            h_flex()
                .gap(px(8.))
                .text_size(px(15.))
                .child(Spinner::new().small())
                .child(progress.message.clone())
                .children(percent.map(|p| div().text_color(cx.theme().muted_foreground).child(p))),
        )
        .child(
            frame(div(), drawing.shape)
                .bg(cx.theme().secondary)
                .with_animation(
                    SharedString::from(format!("drawing-pulse-{id}")),
                    Animation::new(Duration::from_secs(2))
                        .repeat()
                        .with_easing(pulsating_between(0.35, 0.9)),
                    |this, delta| this.opacity(delta),
                ),
        )
}

/// A web search above the reply it led to, with links to what it found.
fn render_search(id: SharedString, search: &Search, cx: &App) -> impl IntoElement {
    let outcome = match &search.error {
        Some(error) => Some(error.clone()),
        None if search.pages.is_empty() => Some("Nothing found".into()),
        None => None,
    };
    v_flex()
        .id(id.clone())
        .test_support()
        .gap(px(2.))
        .text_size(LABEL_SIZE)
        .text_color(cx.theme().muted_foreground)
        .child(
            h_flex()
                .gap(px(6.))
                .child(Icon::new(LucideIcon::Globe).size(px(13.)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("Searched the web for “{}”", search.query)),
                ),
        )
        .child(
            h_flex()
                .flex_wrap()
                .pl(px(19.))
                .gap_x(px(10.))
                .children(outcome)
                .children(search.pages.iter().enumerate().map(|(n, page)| {
                    Link::new(SharedString::from(format!("{id}-{n}")))
                        .href(page.url.clone())
                        .child(page.site().to_string())
                })),
        )
}

/// A faint 1px line between parts of the sidebar.
fn hairline(cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_shrink_0()
        .h(px(1.))
        .mx(ROW_PADDING)
        .bg(cx.theme().border.opacity(0.65))
}

/// A sidebar row.
fn row(
    id: impl Into<ElementId>,
) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement {
    h_flex()
        .id(id)
        .test_support()
        .tab_index(0)
        .flex_shrink_0()
        .w_full()
        .h(px(34.))
        .px(ROW_PADDING)
        .rounded(px(12.))
        .text_size(px(13.5))
        .cursor_pointer()
}

/// A sidebar row that leads somewhere other than a chat.
fn nav_row(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    is_open: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
    let hovered = HOVERED_ROW.bg(cx);
    row(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .gap(px(9.))
        .font_medium()
        .map(|this| {
            if is_open {
                this.bg(ACTIVE_ROW.bg(cx)).text_color(cx.theme().foreground)
            } else {
                this.hover(move |this| this.bg(hovered))
            }
        })
        .child(Icon::new(icon).size(px(16.)))
        .child(label)
}

/// What kind of chat a row is, for its leading icon.
#[derive(Clone, Copy)]
enum ChatKind {
    Code,
    Image,
    File,
    Chat,
}

impl ChatKind {
    fn of(chat: &Conversation) -> Self {
        if chat.model.starts_with("image/") || chat.pictures().next().is_some() {
            return Self::Image;
        }
        if chat
            .messages
            .iter()
            .any(|message| message.content.contains("```"))
        {
            return Self::Code;
        }
        if chat
            .messages
            .iter()
            .any(|message| !message.attachments.is_empty())
        {
            return Self::File;
        }
        Self::Chat
    }

    fn icon(self) -> LucideIcon {
        match self {
            Self::Code => LucideIcon::Code,
            Self::Image => LucideIcon::Image,
            Self::File => LucideIcon::FileText,
            Self::Chat => LucideIcon::MessageSquare,
        }
    }
}

/// Whether a chat matches what is in the search field: title, model, message
/// text or an attached file's name.
fn chat_matches(chat: &Conversation, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if chat.display_title().to_lowercase().contains(query)
        || chat.model.to_lowercase().contains(query)
        || display_name(&chat.model).to_lowercase().contains(query)
    {
        return true;
    }
    chat.messages.iter().any(|message| {
        message.content.to_lowercase().contains(query)
            || message
                .attachments
                .iter()
                .any(|file| file.name.to_lowercase().contains(query))
            || message
                .picture
                .as_ref()
                .is_some_and(|picture| picture.model.to_lowercase().contains(query))
    })
}

/// One compact telemetry meter.
fn usage_meter(
    label: &'static str,
    value: String,
    ratio: f32,
    cx: &App,
) -> impl IntoElement + use<> {
    // Memory is often three quarters full on a healthy Mac, which is no news.
    let (bar, text) = if ratio > 0.95 {
        (cx.theme().danger, cx.theme().danger)
    } else if ratio > 0.85 {
        let amber: Hsla = if cx.theme().is_dark() {
            rgb(0xfbbf24).into()
        } else {
            rgb(0xc2670a).into()
        };
        (amber, amber)
    } else {
        (cx.theme().primary, cx.theme().foreground)
    };
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .text_size(px(11.5))
                .line_height(px(14.))
                .child(div().text_color(cx.theme().muted_foreground).child(label))
                .child(div().font_medium().text_color(text).child(value)),
        )
        .child(
            div()
                .h(px(4.))
                .w_full()
                .rounded_full()
                .bg(cx.theme().border.opacity(0.45))
                .child(
                    div()
                        .h_full()
                        .w(relative(ratio.clamp(0., 1.)))
                        .rounded_full()
                        .bg(bar),
                ),
        )
}

/// The heading a conversation is listed under, going by calendar days.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DateGroup {
    Today,
    Yesterday,
    PreviousWeek,
    PreviousMonth,
    Older,
}

impl DateGroup {
    /// Where something last used at `then` belongs, as seen at `now` in `zone`.
    /// Both times are in milliseconds since the Unix epoch.
    fn of(then: u64, now: u64, zone: &TimeZone) -> Self {
        let date = |millis: u64| -> Option<Date> {
            let time = Timestamp::from_millisecond(millis.try_into().ok()?).ok()?;
            Some(zone.to_datetime(time).date())
        };
        // A time in the future means the clock went back.
        if then >= now {
            return Self::Today;
        }
        let days = date(then)
            .zip(date(now))
            .and_then(|(then, now)| then.until(now).ok())
            .map(|span| span.get_days());
        match days {
            Some(..=0) => Self::Today,
            Some(1) => Self::Yesterday,
            Some(2..=7) => Self::PreviousWeek,
            Some(8..=30) => Self::PreviousMonth,
            _ => Self::Older,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::PreviousWeek => "Previous 7 days",
            Self::PreviousMonth => "Previous 30 days",
            Self::Older => "Older",
        }
    }
}

impl Render for ChatApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placeholder = match self.image_model() {
            Some(model)
                if model.supports_editing && !self.drafts.is_empty()
                    || self.edit_last && self.editable_picture().is_some() =>
            {
                "Describe how to change the image"
            }
            Some(_) => "Describe your image",
            None => "Ask anything",
        };
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            self.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
        h_flex()
            .id("app-root")
            .relative()
            .size_full()
            .items_stretch()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(14.))
            .line_height(px(23.))
            .key_context(KEY_CONTEXT)
            .on_drag_move::<ExternalPaths>(cx.listener(
                |this, _: &DragMoveEvent<ExternalPaths>, _, cx| this.set_drop_hover(true, cx),
            ))
            .on_file_drop_exit(
                cx.listener(|this, _: &FileDropEvent, _, cx| this.set_drop_hover(false, cx)),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.set_drop_hover(false, cx);
                let paths: Vec<PathBuf> = paths.0.iter().cloned().collect();
                if !paths.is_empty() {
                    this.page = Page::Chat;
                    this.attach_files(paths, cx);
                }
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &NewChat, window, cx| this.open_chat(None, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SearchChats, window, cx| this.toggle_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_open = !this.sidebar_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &StopGenerating, _, cx| this.stop_reply(cx)))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.toggle_settings(window, cx)),
            )
            .when(self.sidebar_open, |this| {
                this.child(self.render_sidebar(window, cx))
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pt(HEADER_HEIGHT)
                    .map(|this| {
                        if self.page == Page::Settings {
                            this.child(self.render_settings(cx))
                        } else if self.page == Page::Library {
                            this.child(self.render_library(window, cx))
                        } else if self.current.is_some() {
                            this.child(self.render_messages(cx))
                                .child(self.render_composer(cx))
                        } else {
                            this.child(self.render_new_chat(cx))
                                .child(self.render_composer(cx))
                        }
                    }),
            )
            .child(self.render_header(window, cx))
            .when(self.drop_hover, |this| {
                this.child(
                    div()
                        .id("drop-overlay")
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_2()
                        .border_color(cx.theme().primary)
                        .bg(cx.theme().background.opacity(0.86))
                        .child(
                            v_flex()
                                .gap(px(8.))
                                .items_center()
                                .text_color(cx.theme().primary)
                                .child(Icon::new(LucideIcon::Paperclip).size(px(32.)))
                                .child(
                                    div()
                                        .text_size(px(17.))
                                        .font_medium()
                                        .child("Drop files to attach"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(
                                            "Images, PDFs and text files go with your next message",
                                        ),
                                ),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::Write as _,
        net::{TcpListener, TcpStream},
        sync::mpsc,
        time::Duration,
    };

    use gpui_kit::{
        AppContext as _, Entity, KeyBinding, TestAppContext, WindowAppearance, WindowHandle,
        base::Root,
        component::{ActiveTheme as _, WindowExt as _},
        px, size,
        test::{TestAppContextExt as _, TestWindowExt as _},
    };

    use jiff::{Timestamp, tz::TimeZone};

    use super::ChatApp;
    use crate::{
        KEY_CONTEXT, NewChat,
        ollama::{
            Ollama,
            tests::{PAGES, SEARCH_CALL, accept, respond, serve},
        },
        store::{Conversation, Role, Store, now_millis},
        web::Exa,
    };

    const MODELS: (&str, &str) = (
        "200 OK",
        r#"{"models":[{"name":"a:latest"},{"name":"b:7b"}]}"#,
    );
    const REPLY: (&str, &str) = (
        "200 OK",
        "{\"message\":{\"content\":\"Hello\"},\"done\":false}\n{\"message\":{\"content\":\" **you**\"},\"done\":true,\"total_duration\":19300000000,\"eval_count\":20796,\"eval_duration\":18000000000}\n",
    );
    const FAILURE: (&str, &str) = ("500 Internal Server Error", r#"{"error":"boom"}"#);
    const TITLE: (&str, &str) = (
        "200 OK",
        "{\"message\":{\"content\":\"\\\"Friendly Greeting.\\\"\"},\"done\":true}\n",
    );
    /// The start of a reply that is still being written.
    const PARTIAL: &str =
        "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"message\":{\"content\":\"Hel\"}}\n";

    fn open(
        cx: &mut TestAppContext,
        dir: &std::path::Path,
        responses: Vec<(&'static str, &'static str)>,
    ) -> (WindowHandle<Root>, Entity<ChatApp>) {
        open_at(cx, dir, &serve(responses))
    }

    fn open_at(
        cx: &mut TestAppContext,
        dir: &std::path::Path,
        host: &str,
    ) -> (WindowHandle<Root>, Entity<ChatApp>) {
        // Replies come from a real socket on another thread.
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(cx);
        });
        let ollama = Ollama::new(host);
        let mut app = None;
        let window = cx.open_window(size(px(1000.), px(700.)), |window, cx| {
            let view = cx.new(|cx| ChatApp::new(Store::new(dir.into()), ollama, window, cx));
            app = Some(view.clone());
            Root::new(view, window, cx)
        });
        (window, app.unwrap())
    }

    /// Wait in real time, as the server answers on a real thread.
    async fn wait(
        cx: &mut TestAppContext,
        window: WindowHandle<Root>,
        app: &Entity<ChatApp>,
        done: impl Fn(&ChatApp, &gpui_kit::App) -> bool,
    ) {
        for _ in 0..500 {
            cx.run_until_parked();
            if cx.read(|cx| done(app.read(cx), cx)) {
                cx.wait_for(window.into(), Duration::ZERO, |_, _| true)
                    .await;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    const MORE_MODELS: (&str, &str) = (
        "200 OK",
        r#"{"models":[{"name":"c:latest"},{"name":"a:latest"},{"name":"b:7b"}]}"#,
    );

    fn open_models(cx: &mut TestAppContext, window: WindowHandle<Root>) {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("open-models", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            assert!(window.has_active_dialog(cx));
            window.render_frame(cx);
        })
        .unwrap();
    }

    fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn shows(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) -> bool {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .unwrap()
    }

    fn names(app: &ChatApp) -> Vec<&str> {
        app.model_list.iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn names_models() {
        for (name, shown) in [
            ("lfm3:latest", "Liquid FM 3"),
            ("lfm3:1.7b", "Liquid FM 3 1.7b"),
            ("mistral:latest", "mistral"),
            ("qwen3:7b", "qwen3:7b"),
            ("hf.co/a/b:latest", "hf.co/a/b"),
        ] {
            assert_eq!(super::display_name(name), shown);
        }
    }

    #[gpui_kit::test]
    async fn opening_the_models_refreshes_them(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        // Each response answers one request, so an extra one would show.
        let (window, app) = open(cx, temp.path(), vec![MODELS, MORE_MODELS, FAILURE, MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        cx.update(|cx| {
            app.update(cx, |app, _| app.selected = Some("b:7b".into()));
        });
        let close = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.press("escape", cx);
                assert!(!window.has_active_dialog(cx));
            })
            .unwrap();
            cx.run_until_parked();
        };
        let answered = |app: &ChatApp, _: &gpui_kit::App| app.models_request.is_none();
        let check = |cx: &mut TestAppContext, expected: &[&str]| {
            cx.read(|cx| {
                let app = app.read(cx);
                assert_eq!(names(app), expected);
                assert!(matches!(app.models, super::Models::Ready));
                assert_eq!(app.selected.as_deref(), Some("b:7b"));
            });
        };

        open_models(cx, window);
        wait(cx, window, &app, answered).await;
        check(cx, &["c:latest", "a:latest", "b:7b"]);
        assert!(shows(cx, window, "model-c:latest"));
        // The one in use has nothing to click.
        assert!(shows(cx, window, "model-b:7b") && !shows(cx, window, "use-b:7b"));

        // A failed refresh keeps the list.
        close(cx);
        open_models(cx, window);
        wait(cx, window, &app, answered).await;
        check(cx, &["c:latest", "a:latest", "b:7b"]);

        // A removed model leaves the list.
        close(cx);
        open_models(cx, window);
        wait(cx, window, &app, answered).await;
        check(cx, &["a:latest", "b:7b"]);
        assert!(!shows(cx, window, "model-c:latest"));
    }

    #[gpui_kit::test]
    async fn learns_more_about_each_model(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        // The last list is never asked for, but keeps the server around.
        let (window, app) = open(cx, temp.path(), vec![MODELS, MODELS, MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        cx.read(|cx| assert!(app.read(cx).facts_request.is_none()));
        open_models(cx, window);
        wait(cx, window, &app, |app, _| app.facts.len() == 2).await;
        cx.read(|cx| {
            let app = app.read(cx);
            let facts = &app.facts[&app.model_list[0]];
            assert_eq!(facts.context_length, Some(262_144));
        });
    }

    #[gpui_kit::test]
    async fn a_new_host_outdates_a_refresh(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, MORE_MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, _, cx| {
            app.update(cx, |app, cx| {
                app.refresh_models(cx);
                app.ollama = Ollama::new(&serve(vec![(
                    "200 OK",
                    r#"{"models":[{"name":"d:latest"}]}"#,
                )]));
                app.load_models(cx);
            });
        })
        .unwrap();
        wait(cx, window, &app, |app, _| app.models_request.is_none()).await;
        // Give the outdated answer every chance to arrive.
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
        cx.read(|cx| assert_eq!(names(app.read(cx)), ["d:latest"]));
    }

    #[gpui_kit::test]
    async fn new_chat_fits_the_smallest_window(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![FAILURE, MODELS]);
        cx.simulate_window_resize(window.into(), size(px(640.), px(400.)));
        let check = |cx: &mut TestAppContext, ids: &[&'static str]| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                for id in ids {
                    let bounds = window.find(*id).bounds();
                    assert!(
                        bounds.top() >= px(44.) && bounds.bottom() <= px(392.),
                        "{id}: {bounds:?}"
                    );
                }
            })
            .unwrap()
        };
        wait(cx, window, &app, |app, _| app.models_request.is_none()).await;
        check(cx, &["get-ollama", "retry-models", "composer"]);

        cx.update_window(window.into(), |_, window, cx| {
            window.click("retry-models", cx)
        })
        .unwrap();
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        check(cx, &["composer"]);

        // A long prompt still leaves the whole composer on screen.
        cx.update_window(window.into(), |_, window, cx| {
            for _ in 0..12 {
                window.input("line", cx);
                window.press("shift-enter", cx);
            }
        })
        .unwrap();
        check(cx, &["composer"]);
    }

    #[gpui_kit::test]
    async fn shows_the_way_to_a_first_model(cx: &mut TestAppContext) {
        let none = ("200 OK", r#"{"models":[]}"#);
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![FAILURE, none, none, MODELS]);
        let answered = |app: &ChatApp, _: &gpui_kit::App| app.models_request.is_none();
        wait(cx, window, &app, answered).await;
        click(cx, window, "get-ollama");
        assert_eq!(cx.opened_url().as_deref(), Some(super::OLLAMA_DOWNLOAD));

        // Ollama is there now, but has no models.
        click(cx, window, "retry-models");
        wait(cx, window, &app, answered).await;
        assert!(!shows(cx, window, "get-ollama"));
        click(cx, window, "copy-pull");
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(super::PULL_COMMAND));

        // The sheet with every model has the same steps, and those for images.
        open_models(cx, window);
        wait(cx, window, &app, answered).await;
        assert!(shows(cx, window, "models-copy-pull"));
        click(cx, window, "models-image-setup");
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/bm611/chat#images")
        );
        click(cx, window, "models-retry");
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        assert!(!shows(cx, window, "models-copy-pull"));
    }

    #[test]
    fn groups_by_calendar_day() {
        use super::DateGroup::{self, *};

        // Five hours behind UTC, so local midnight is not UTC midnight.
        let zone = TimeZone::fixed(jiff::tz::offset(-5));
        let at = |time: &str| time.parse::<Timestamp>().unwrap().as_millisecond() as u64;
        let now = at("2026-03-31T00:30:00-05:00");
        for (then, expected) in [
            ("2026-03-31T00:30:00-05:00", Today),
            ("2026-03-31T00:00:00-05:00", Today),
            // An hour ago at most, but before midnight.
            ("2026-03-30T23:59:59-05:00", Yesterday),
            ("2026-03-30T00:00:00-05:00", Yesterday),
            ("2026-03-29T23:59:59-05:00", PreviousWeek),
            ("2026-03-24T00:00:00-05:00", PreviousWeek),
            ("2026-03-23T23:59:59-05:00", PreviousMonth),
            ("2026-03-01T00:00:00-05:00", PreviousMonth),
            ("2026-02-28T23:59:59-05:00", Older),
            // The clock went back.
            ("2026-04-02T12:00:00-05:00", Today),
        ] {
            assert_eq!(DateGroup::of(at(then), now, &zone), expected, "{then}");
        }
        // In UTC the same two moments share a day.
        let then = at("2026-03-30T23:59:59-05:00");
        assert_eq!(DateGroup::of(then, now, &TimeZone::UTC), Today);
        assert_eq!(DateGroup::of(then, now, &TimeZone::unknown()), Today);
    }

    #[gpui_kit::test]
    async fn lists_history_under_date_headings(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let now = now_millis();
        let day = 24 * 60 * 60 * 1000;
        let mut ids = Vec::new();
        for (title, age) in [("Fresh", 0), ("Stale", 100), ("Ancient", 200)] {
            let mut chat = Conversation::new(title, "a:latest".into());
            chat.updated_at = now - age * day;
            store.save(&chat).unwrap();
            ids.push(gpui_kit::SharedString::from(format!("chat-{}", chat.id)));
        }
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let top = |window: &mut gpui_kit::Window, id: &gpui_kit::SharedString| {
                window.find(id.clone()).bounds().top()
            };
            let today = top(window, &"Today".into());
            let older = top(window, &"Older".into());
            assert!(today < top(window, &ids[0]));
            assert!(top(window, &ids[0]) < older);
            assert!(older < top(window, &ids[1]));
            assert!(top(window, &ids[1]) < top(window, &ids[2]));
            for empty in ["Yesterday", "Previous 7 days", "Previous 30 days"] {
                assert!(window.try_find(empty).is_none(), "{empty}");
            }

            // Search results are grouped too.
            window.click("search-chats", cx);
            window.input("stale", cx);
            window.render_frame(cx);
            assert!(window.try_find("Today").is_none());
            assert!(window.try_find("Older").is_some());
            window.input("zzz", cx);
            window.render_frame(cx);
            assert!(window.try_find("Older").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn delete_button_takes_room_only_on_hover(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let mut chat = Conversation::new(&"A very long title ".repeat(4), "a:latest".into());
        chat.push(Role::User, "Hi".into());
        Store::new(temp.path().into()).save(&chat).unwrap();
        let id = gpui_kit::SharedString::from(format!("chat-{}", chat.id));
        let menu_id = gpui_kit::SharedString::from(format!("chat-menu-{}", chat.id));
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let row = window.find(id.clone()).bounds();
            let title = window.within(id.clone()).find("chat-title").bounds();
            let kind_icon = window.within(id.clone()).find_all("chat-title");
            assert_eq!(kind_icon.len(), 1);
            // The title has the row minus its padding and the leading kind icon,
            // and lines up with the labels of the rows above the history.
            assert_eq!(title.left() - row.left(), px(35.));
            assert!(title.right() <= row.right() - px(10.));

            window.hover(id.clone(), cx);
            window.render_frame(cx);
            window.render_frame(cx);
            let title = window.within(id.clone()).find("chat-title").bounds();
            let menu = window.within(id.clone()).find(menu_id.clone()).bounds();
            assert!(title.right() <= menu.left(), "{title:?} {menu:?}");
            assert!(menu.right() <= row.right(), "{menu:?} {row:?}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn header_keeps_its_buttons_and_places_the_title(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let mut chat = Conversation::new("Short", "a:latest".into());
        chat.push(Role::User, "Hi".into());
        Store::new(temp.path().into()).save(&chat).unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            // A new chat has no title, and the sidebar already has New chat.
            assert!(window.try_find("header-title").is_none());
            assert!(window.try_find("header-new-chat").is_none());
            let toggle = window.find("toggle-sidebar").bounds();
            let search = window.find("search-chats").bounds();

            app.update(cx, |app, cx| {
                app.open_chat(Some(chat.id.clone()), window, cx)
            });
            window.render_frame(cx);
            // Over the panel, just past the sidebar.
            assert_eq!(window.find("header-title").bounds().left(), px(276.));

            window.click("toggle-sidebar", cx);
            window.render_frame(cx);
            assert!(!app.read(cx).sidebar_open);
            assert!(window.try_find("header-new-chat").is_some());
            assert_eq!(window.find("toggle-sidebar").bounds(), toggle);
            assert_eq!(window.find("search-chats").bounds(), search);
            assert_eq!(window.find_all("toggle-sidebar").len(), 1);
            assert_eq!(window.find_all("search-chats").len(), 1);
            let closed = window.find("header-title").bounds().left();
            assert!(closed >= search.right(), "{closed:?} {search:?}");

            app.update(cx, |app, cx| {
                app.chats[0].data.title = "A very long title ".repeat(20);
                cx.notify();
            });
        })
        .unwrap();

        // The narrowest the window goes.
        cx.simulate_window_resize(window.into(), size(px(640.), px(400.)));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let search = window.find("search-chats").bounds();
            let title = window.find("header-title").bounds();
            assert!(title.left() >= search.right(), "{title:?} {search:?}");
            let new_chat = window.find("header-new-chat").bounds();
            assert!(title.right() <= new_chat.left(), "{title:?} {new_chat:?}");
            assert!(new_chat.right() <= px(640.), "{new_chat:?}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn shows_usage_above_the_settings(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        assert!(!shows(cx, window, "usage"));
        cx.update(|cx| {
            app.update(cx, |app, cx| {
                app.usage = Some(crate::usage::tests::BUSY);
                cx.notify();
            })
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let usage = window.find("usage").bounds();
            let settings = window.find("open-settings").bounds();
            assert!(usage.bottom() <= settings.top() && usage.right() <= px(250.));
            assert!(settings.top() - usage.bottom() < px(12.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn usage_popover_lists_and_unloads_models(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        let temp = tempfile::tempdir().unwrap();
        let unload = (
            "200 OK",
            r#"{"model":"big:latest","done":true,"done_reason":"unload"}"#,
        );
        let (window, app) = open(cx, temp.path(), vec![MODELS, unload]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        cx.update(|cx| {
            app.update(cx, |app, cx| {
                app.usage = Some(crate::usage::tests::BUSY);
                cx.notify();
            })
        });
        click(cx, window, "usage");
        wait(cx, window, &app, |app, _| app.running.is_some()).await;
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let loaded = window.find("running-big:latest");
            assert!(loaded.bounds().size.width > px(0.));
            window.click("unload-big:latest", cx);
        })
        .unwrap();
        cx.run_until_parked();
        wait(cx, window, &app, |app, _| {
            app.running.as_ref().is_some_and(Vec::is_empty) && app.unloading.is_empty()
        })
        .await;
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("running-big:latest").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn message_actions_edit_fork_and_regenerate(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, REPLY, TITLE, REPLY]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        type_and_send(cx, window, "Hi there");
        wait(cx, window, &app, settled).await;

        let (chat_id, user_button, reply_button, fork_button) = cx.read(|cx| {
            let chat = &app.read(cx).chats[0].data;
            assert_eq!(chat.messages[1].model.as_deref(), Some("a:latest"));
            (
                chat.id.clone(),
                gpui_kit::SharedString::from(format!("edit-message-{}-0", chat.id)),
                gpui_kit::SharedString::from(format!("regenerate-message-{}-1", chat.id)),
                gpui_kit::SharedString::from(format!("fork-message-{}-1", chat.id)),
            )
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(user_button.clone()).is_some());
            assert!(window.try_find(reply_button.clone()).is_some());
            assert!(window.try_find(fork_button.clone()).is_some());
            window.click(reply_button.clone(), cx);
        })
        .unwrap();
        wait(cx, window, &app, settled).await;
        cx.read(|cx| {
            let chat = app.read(cx).current_chat().unwrap();
            assert_eq!(chat.data.messages.len(), 2);
            assert_eq!(chat.data.messages[1].model.as_deref(), Some("a:latest"));
        });

        // Forking keeps the branch and makes it the open chat.
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(fork_button.clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.chats.len(), 2);
            let fork = &app.chats[0].data;
            assert!(fork.id != chat_id);
            assert!(fork.title.ends_with("(fork)"));
            assert_eq!(fork.messages.len(), 2);
            assert_eq!(app.current.as_deref(), Some(fork.id.as_str()));
        });

        // Edit & resend puts the user's text back in the composer.
        let fork_id = cx.read(|cx| app.read(cx).chats[0].data.id.clone());
        let fork_edit = gpui_kit::SharedString::from(format!("edit-message-{fork_id}-0"));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(fork_edit, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.input.read(cx).value().as_str(), "Hi there");
            assert!(app.current_chat().unwrap().data.messages.is_empty());
        });
    }

    #[gpui_kit::test]
    async fn earlier_messages_show_their_actions_when_needed(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let mut chat = Conversation::new("Walks", "a:latest".into());
        chat.push(Role::User, "Hi".into());
        chat.push(Role::Assistant, "Hello".into());
        Store::new(temp.path().into()).save(&chat).unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        let id = |part: &str, ix: usize| {
            gpui_kit::SharedString::from(format!("{part}-{}-{ix}", chat.id))
        };
        let (question, reply) = (id("actions", 0), id("actions", 1));
        let message = id("message", 0);
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_chat(Some(chat.id.clone()), window, cx)
            });
            window.render_frame(cx);
            assert!(window.find(reply.clone()).visible());
            assert!(!window.find(question.clone()).visible());
            let before = window.find(reply.clone()).bounds();

            window.hover(message.clone(), cx);
            window.render_frame(cx);
            assert!(window.find(question.clone()).visible());
            assert_eq!(window.find(reply.clone()).bounds(), before);
            window.hover("open-settings", cx);
            window.render_frame(cx);
            assert!(!window.find(question.clone()).visible());

            // Its buttons can be reached with the keyboard, so they show then.
            let shown = (0..60).any(|_| {
                window.press("shift-tab", cx);
                window.render_frame(cx);
                window.find(question.clone()).visible()
            });
            assert!(shown);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn prompt_settings_and_context_ring_work(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("context-usage").is_some());
            window.click("context-usage", cx);
        })
        .unwrap();
        wait(cx, window, &app, |app, _| !app.facts.is_empty()).await;

        click(cx, window, "prompt-settings");
        click(cx, window, "temperature-up");
        click(cx, window, "thinking-toggle");
        cx.read(|cx| {
            let app = app.read(cx);
            assert!((app.temperature - 0.8).abs() < 0.001);
            assert_eq!(app.thinking, Some(true));
        });
        click(cx, window, "prompt-settings");
        let settings = Store::new(temp.path().into()).load_settings();
        assert_eq!(settings.temperature, Some(0.8));
        assert_eq!(settings.thinking, Some(true));
    }

    #[gpui_kit::test]
    async fn new_chat_button_shows_its_shortcut(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        cx.update(|cx| {
            cx.bind_keys([KeyBinding::new("cmd-n", NewChat, Some(KEY_CONTEXT))]);
        });
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let button = window.find("new-chat").bounds();
            let shortcut = window.find("new-chat-shortcut").bounds();
            assert!(shortcut.size.width > px(0.));
            assert!(button.right() - shortcut.right() <= px(12.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn chats_and_keeps_history(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, REPLY, TITLE, FAILURE, REPLY]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        let send = |cx: &mut TestAppContext, text: &str| {
            cx.update_window(window.into(), |_, window, cx| {
                window.input(text, cx);
                window.press("enter", cx);
            })
            .unwrap();
        };
        let idle = |app: &ChatApp, _: &gpui_kit::App| !app.is_replying();

        send(cx, "Hi there");
        // The title arrives after the reply, and has to before the next send.
        wait(cx, window, &app, |app, _| app.chats[0].data.titled).await;
        let saved = Store::new(temp.path().into()).load();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].title, "Friendly Greeting");
        assert_eq!(saved[0].model, "a:latest");
        assert_eq!(saved[0].messages[1].content, "Hello **you**");
        let stats = saved[0].messages[1].stats.and_then(|stats| stats.label());
        assert_eq!(stats.as_deref(), Some("19.3s · 1155.3 tok/s"));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let id = gpui_kit::SharedString::from(format!("stats-{}-1", saved[0].id));
            assert!(window.try_find(id).is_some());
        })
        .unwrap();

        // A failed reply leaves the question in place, ready to be retried.
        send(cx, "Again");
        wait(cx, window, &app, idle).await;
        cx.read(|cx| {
            let chat = app.read(cx).current_chat().unwrap();
            assert_eq!(chat.error.as_deref(), Some("boom"));
            assert_eq!(chat.data.messages.len(), 3);
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.click("retry-reply", cx)
        })
        .unwrap();
        wait(cx, window, &app, idle).await;
        cx.read(|cx| {
            let chat = app.read(cx).current_chat().unwrap();
            assert!(chat.error.is_none());
            assert_eq!(chat.data.messages.len(), 4);
            assert_eq!(chat.data.messages[3].role, Role::Assistant);
            assert_eq!(app.read(cx).scroller.read(cx).item_count(), 4);
        });
    }

    fn type_and_send(cx: &mut TestAppContext, window: WindowHandle<Root>, text: &str) {
        cx.update_window(window.into(), |_, window, cx| {
            window.input(text, cx);
            window.press("enter", cx);
        })
        .unwrap();
    }

    /// Neither a reply nor a title is on its way.
    fn settled(app: &ChatApp, _: &gpui_kit::App) -> bool {
        app.chats
            .first()
            .is_some_and(|chat| chat.reply.is_none() && chat.titling.is_none())
    }

    /// Write an endless answer until the app hangs up, then report that.
    fn trickle(mut stream: TcpStream, hung_up: mpsc::Sender<()>) {
        std::thread::spawn(move || {
            let chunk = b"{\"message\":{\"content\":\"\"},\"done\":false}\n";
            let mut result = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            while result.is_ok() {
                std::thread::sleep(Duration::from_millis(5));
                result = stream.write_all(chunk);
            }
            hung_up.send(()).ok();
        });
    }

    #[gpui_kit::test]
    async fn searches_the_web_for_models_with_tools(cx: &mut TestAppContext) {
        const MODELS: (&str, &str) = (
            "200 OK",
            r#"{"models":[{"name":"a:latest","capabilities":["completion","tools"]}]}"#,
        );
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, SEARCH_CALL, REPLY, TITLE]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        let exa = Exa::at(&format!("http://{}", serve(vec![PAGES])), "key");
        cx.update(|cx| app.update(cx, |app, _| app.exa = Some(exa)));

        type_and_send(cx, window, "Rust?");
        wait(cx, window, &app, settled).await;
        let saved = Store::new(temp.path().into()).load();
        let reply = &saved[0].messages[1];
        assert_eq!(reply.content, "Hello **you**");
        assert_eq!(reply.searches.len(), 1);
        assert_eq!(reply.searches[0].pages[0].title, "Rust");
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(app.read(cx).chats[0].searching.is_none());
            let id = gpui_kit::SharedString::from(format!("search-{}-1-0", saved[0].id));
            assert!(window.try_find(id).is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn titles_a_chat_without_touching_the_rest(cx: &mut TestAppContext) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let (requests, received) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            respond(accept(&listener).0, MODELS);
            respond(accept(&listener).0, REPLY);
            let (stream, request) = accept(&listener);
            requests.send(request).unwrap();
            // Hold the title back, to see the chat as it was without it.
            held.recv().unwrap();
            respond(stream, TITLE);
        });
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_at(cx, temp.path(), &host);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        type_and_send(cx, window, "Hi there");
        wait(cx, window, &app, |app, _| {
            app.chats.first().is_some_and(|chat| chat.reply.is_none())
        })
        .await;
        let request = received.recv_timeout(Duration::from_secs(5)).unwrap();
        let request: serde_json::Value = serde_json::from_str(&request).unwrap();
        assert_eq!(request["think"], false);
        let prompt = request["messages"][0]["content"].as_str().unwrap();
        assert!(prompt.contains("Hello **you**"), "{prompt}");
        let before = cx.read(|cx| {
            let app = app.read(cx);
            assert!(!app.is_replying());
            assert_eq!(app.chats[0].data.title, "Greeting");
            app.chats[0].data.clone()
        });

        release.send(()).unwrap();
        wait(cx, window, &app, settled).await;
        let mut expected = before;
        expected.title = "Friendly Greeting".into();
        expected.titled = true;
        cx.read(|cx| {
            let chat = &app.read(cx).chats[0];
            assert_eq!(chat.data, expected);
            assert!(chat.error.is_none());
        });
        assert_eq!(Store::new(temp.path().into()).load(), [expected]);
    }

    #[gpui_kit::test]
    async fn a_failed_title_is_silent_and_tried_again(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, REPLY, FAILURE, REPLY, TITLE]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        type_and_send(cx, window, "Hi there");
        wait(cx, window, &app, settled).await;
        cx.read(|cx| {
            let chat = &app.read(cx).chats[0];
            assert_eq!(chat.data.title, "Greeting");
            assert!(!chat.data.titled);
            assert!(chat.error.is_none());
        });

        type_and_send(cx, window, "Again");
        wait(cx, window, &app, settled).await;
        cx.read(|cx| {
            assert_eq!(app.read(cx).chats[0].data.title, "Friendly Greeting");
        });
    }

    #[gpui_kit::test]
    async fn failed_and_stopped_replies_get_no_title(cx: &mut TestAppContext) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let (more, next) = mpsc::channel();
        std::thread::spawn(move || {
            respond(accept(&listener).0, MODELS);
            respond(accept(&listener).0, FAILURE);
            let mut stream = accept(&listener).0;
            stream.write_all(PARTIAL.as_bytes()).unwrap();
            // Keep the reply open, and watch for any request after it.
            listener.set_nonblocking(true).unwrap();
            while let Ok(done) = next.recv() {
                let done: mpsc::Sender<bool> = done;
                done.send(listener.accept().is_ok()).unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_at(cx, temp.path(), &host);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        type_and_send(cx, window, "Hi there");
        wait(cx, window, &app, |app, _| {
            app.chats.first().is_some_and(|chat| chat.reply.is_none())
        })
        .await;
        cx.read(|cx| assert!(app.read(cx).chats[0].titling.is_none()));

        type_and_send(cx, window, "Again");
        wait(cx, window, &app, |app, _| {
            let last = app.chats[0].data.messages.last();
            last.is_some_and(|m| m.content == "Hel")
        })
        .await;
        cx.update(|cx| app.update(cx, |app, cx| app.stop_reply(cx)));
        cx.run_until_parked();
        cx.read(|cx| {
            let chat = &app.read(cx).chats[0];
            assert!(chat.reply.is_none() && chat.titling.is_none());
            assert!(!chat.data.titled);
            assert_eq!(chat.data.messages.last().unwrap().stats, None);
        });
        std::thread::sleep(Duration::from_millis(100));
        let (done, asked) = mpsc::channel();
        more.send(done).unwrap();
        assert!(!asked.recv().unwrap());
    }

    #[gpui_kit::test]
    async fn sending_or_deleting_hangs_up_on_a_title(cx: &mut TestAppContext) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let (hung_up, hang_ups) = mpsc::channel();
        std::thread::spawn(move || {
            respond(accept(&listener).0, MODELS);
            for _ in 0..2 {
                respond(accept(&listener).0, REPLY);
                trickle(accept(&listener).0, hung_up.clone());
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_at(cx, temp.path(), &host);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        let writing_title = |count: usize| {
            move |app: &ChatApp, _: &gpui_kit::App| {
                app.chats
                    .first()
                    .is_some_and(|chat| chat.titling.is_some() && chat.data.messages.len() == count)
            }
        };

        type_and_send(cx, window, "Hi there");
        wait(cx, window, &app, writing_title(2)).await;

        // The next reply gets through, and another title is asked for after it.
        type_and_send(cx, window, "Again");
        cx.run_until_parked();
        hang_ups.recv_timeout(Duration::from_secs(5)).unwrap();
        wait(cx, window, &app, writing_title(4)).await;

        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                let id = app.chats[0].data.id.clone();
                app.delete_chat(&id, window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        hang_ups.recv_timeout(Duration::from_secs(5)).unwrap();
        cx.run_until_parked();
        assert!(Store::new(temp.path().into()).load().is_empty());
    }

    #[gpui_kit::test]
    async fn prompt_stays_put_when_the_chat_starts(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, REPLY, TITLE]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        let composer = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.find("composer").bounds()
            })
            .unwrap()
        };
        let new = composer(cx);
        assert!(new.bottom() > px(670.), "{new:?}");
        assert!(new.size.height < px(130.), "{new:?}");
        // Centred on the panel.
        assert_eq!(new.center().x, px((260. + 1000.) / 2.));

        type_and_send(cx, window, "Hi");
        wait(cx, window, &app, |app, _| app.chats[0].data.titled).await;
        assert_eq!(composer(cx), new);
    }

    #[gpui_kit::test]
    async fn prompt_grows_with_its_text(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let one = window.find("composer").bounds();
            let send = window.find("send").bounds();
            // Below the text, in the corner.
            assert!(send.top() > one.center().y - px(10.), "{send:?} {one:?}");
            assert!(one.right() - send.right() < px(16.), "{send:?} {one:?}");

            for _ in 0..4 {
                window.input("line", cx);
                window.press("shift-enter", cx);
            }
            window.render_frame(cx);
            window.render_frame(cx);
            let tall = window.find("composer").bounds();
            let send = window.find("send").bounds();
            assert!(tall.size.height > one.size.height + px(40.), "{tall:?}");
            assert!(tall.bottom() - send.bottom() < px(16.), "{send:?} {tall:?}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn draws_in_the_light_and_the_dark_theme(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            for (appearance, name) in [
                (WindowAppearance::Dark, "Chat Dark"),
                (WindowAppearance::Light, "Chat Light"),
            ] {
                super::Theme::change(appearance, None, cx);
                assert_eq!(cx.theme().theme_name(), name);
                window.render_frame(cx);
                assert!(window.try_find("composer").is_some());
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn opens_and_closes_the_settings_page(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("open-settings", cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).page, super::Page::Settings);
            assert!(window.try_find("save-settings").is_some());
            window.click("open-settings", cx);
            window.render_frame(cx);
            assert!(window.try_find("save-settings").is_none());
        })
        .unwrap();
        cx.read(|cx| assert_eq!(app.read(cx).page, super::Page::Chat));
    }

    #[gpui_kit::test]
    async fn reopens_and_deletes_history(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let mut chat = crate::store::Conversation::new("Old chat", "b:7b".into());
        chat.push(Role::User, "Old chat".into());
        store.save(&chat).unwrap();

        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        // A new chat starts with the model used last.
        wait(cx, window, &app, |app, _| {
            app.selected.as_deref() == Some("b:7b")
        })
        .await;
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_chat(Some(chat.id.clone()), window, cx)
            });
            window.render_frame(cx);
            assert_eq!(app.read(cx).scroller.read(cx).item_count(), 1);

            // Searching hides the chats that don't match.
            let row = gpui_kit::SharedString::from(format!("chat-{}", chat.id));
            assert!(window.try_find(row.clone()).is_some());
            window.click("search-chats", cx);
            window.input("zzz", cx);
            assert!(window.try_find(row.clone()).is_none());
            window.click("search-chats", cx);
            assert!(window.try_find(row).is_some());

            app.update(cx, |app, cx| app.delete_chat(&chat.id, window, cx));
        })
        .unwrap();
        cx.read(|cx| assert!(app.read(cx).current.is_none() && app.read(cx).chats.is_empty()));
        assert!(store.load().is_empty());
    }

    /// Open the app with image generation, by a stand-in for the worker.
    #[cfg(unix)]
    async fn open_with_images(
        cx: &mut TestAppContext,
        dir: &std::path::Path,
        responses: Vec<(&'static str, &'static str)>,
    ) -> (WindowHandle<Root>, Entity<ChatApp>) {
        let (window, app) = open(cx, &dir.join("chats"), responses);
        let studio = crate::images::tests::fake_studio(dir);
        cx.update(|cx| app.update(cx, |app, _| app.studio = Some(studio)));
        wait(cx, window, &app, |app, _| app.models_request.is_none()).await;
        (window, app)
    }

    #[cfg(unix)]
    fn pick(cx: &mut TestAppContext, window: WindowHandle<Root>, app: &Entity<ChatApp>, key: &str) {
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, _| {
                app.selected = Some(key.into());
                app.select_model();
            });
            window.render_frame(cx);
        })
        .unwrap();
        cx.read(|cx| assert_eq!(app.read(cx).selected.as_deref(), Some(key)));
    }

    #[cfg(unix)]
    fn pictures(app: &ChatApp) -> Vec<crate::store::Picture> {
        app.chats[0].data.pictures().cloned().collect()
    }

    /// The requests that reached the stand-in worker.
    #[cfg(unix)]
    fn image_requests(dir: &std::path::Path) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(dir.join("images/requests")).unwrap_or_default();
        let lines = text.lines();
        lines.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn makes_and_edits_pictures(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        // No reply or title is asked of Ollama.
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS]).await;
        cx.read(|cx| {
            // Ollama's models come first, so a new chat starts with one.
            assert_eq!(app.read(cx).selected.as_deref(), Some("a:latest"));
        });
        cx.update_window(window.into(), |_, window, _| {
            assert!(window.try_find("image-shape").is_none());
        })
        .unwrap();
        pick(cx, window, &app, "image/flux2-klein-4b");

        type_and_send(cx, window, "A red fox");
        wait(cx, window, &app, settled).await;
        let first = cx.read(|cx| {
            let chat = &app.read(cx).chats[0];
            assert_eq!(chat.data.title, "A red fox");
            assert!(chat.error.is_none(), "{:?}", chat.error);
            assert!(chat.drawing.is_none());
            pictures(app.read(cx)).remove(0)
        });
        let saved = Store::new(temp.path().join("chats")).load();
        assert_eq!(saved[0].messages[1].picture, Some(first.clone()));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let id = gpui_kit::SharedString::from(format!("picture-{}-1", saved[0].id));
            let picture = window.find(id).bounds();
            assert_eq!(picture.size, size(px(440.), px(440.)));
        })
        .unwrap();

        // The next prompt changes that picture, until that is switched off.
        type_and_send(cx, window, "Make it blue");
        wait(cx, window, &app, settled).await;
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("edit-last", cx);
        })
        .unwrap();
        cx.read(|cx| assert!(!app.read(cx).edit_last));
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                app.input.update(cx, |input, cx| input.focus(window, cx))
            });
        })
        .unwrap();
        type_and_send(cx, window, "A cat");
        wait(cx, window, &app, settled).await;

        let requests = image_requests(temp.path());
        assert_eq!(requests.len(), 3);
        assert!(requests[0].get("images").is_none());
        let edited = requests[1]["images"][0].as_str().unwrap();
        assert!(edited.ends_with(&first.file));
        assert!(requests[2].get("images").is_none());
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(pictures(app).len(), 3);
            assert!(app.edit_last);
        });
    }

    /// Click the button below the prompt, and choose `paths`.
    async fn attach(
        cx: &mut TestAppContext,
        window: WindowHandle<Root>,
        app: &Entity<ChatApp>,
        paths: Vec<std::path::PathBuf>,
    ) {
        click(cx, window, "attach");
        cx.simulate_path_prompt_response(|options| {
            assert!(options.files && options.multiple && !options.directories);
            Some(paths)
        });
        cx.run_until_parked();
        wait(cx, window, app, |app, _| app.attaching.is_none()).await;
    }

    const EYES: (&str, &str) = (
        "200 OK",
        r#"{"models":[{"name":"blind:latest","capabilities":["completion"]},{"name":"eyes:latest","capabilities":["completion","vision"]}]}"#,
    );

    #[gpui_kit::test]
    async fn attaches_files_to_a_message(cx: &mut TestAppContext) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let (requests, received) = mpsc::channel();
        std::thread::spawn(move || {
            // Before the title, the app asks how much context the model has.
            let running = ("200 OK", r#"{"models":[]}"#);
            for response in [MODELS, REPLY, running, TITLE] {
                let (stream, request) = accept(&listener);
                requests.send(request).unwrap();
                respond(stream, response);
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = temp.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let files = vec![
            file("plan.pdf", &crate::attach::tests::pdf("Revenue was 42")),
            file("wrong.txt", b"not this one"),
            file("a.zip", b"PK\0\0"),
        ];
        let data = temp.path().join("chats");
        let (window, app) = open_at(cx, &data, &host);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        assert!(!shows(cx, window, "attachments"));

        attach(cx, window, &app, files).await;
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            // One that can't be read doesn't keep the others out.
            let error = app.read(cx).attach_error.clone().unwrap();
            assert!(error.contains("a.zip") && !error.contains("plan.pdf"));
            assert_eq!(app.read(cx).drafts.len(), 2);

            // The button is in the bottom left corner, level with the send button.
            let composer = window.find("composer").bounds();
            let button = window.find("attach").bounds();
            assert!(button.left() - composer.left() < px(16.), "{button:?}");
            assert!(composer.bottom() - button.bottom() < px(20.), "{button:?}");
            let send = window.find("send").bounds();
            assert!((button.center().y - send.center().y).abs() <= px(1.));
            let chip = window.find(("attachment", 0_usize)).bounds();
            assert!(chip.top() >= composer.top() && chip.bottom() <= button.top());

            window.click(("remove-attachment", 1_usize), cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).drafts[0].name, "plan.pdf");
            assert_eq!(app.read(cx).drafts.len(), 1);
            assert!(app.read(cx).attach_error.is_none());

            // The prompt has the focus again, and a file is enough to send.
            window.press("enter", cx);
        })
        .unwrap();
        wait(cx, window, &app, |app, _| {
            app.chats.first().is_some_and(|chat| chat.data.titled)
        })
        .await;

        let requests: Vec<String> = received.iter().collect();
        let sent: serde_json::Value = serde_json::from_str(&requests[1]).unwrap();
        let content = sent["messages"][0]["content"].as_str().unwrap();
        assert!(
            content.contains("<file name=\"plan.pdf\">\nRevenue was 42"),
            "{content}"
        );
        assert!(requests[3].contains("User: plan.pdf"), "{}", requests[3]);
        let saved = Store::new(data).load();
        assert_eq!(saved[0].messages[0].attachments[0].name, "plan.pdf");
        assert!(cx.read(|cx| app.read(cx).drafts.is_empty()));
        assert!(!shows(cx, window, "attachments"));
        cx.update_window(window.into(), |_, window, _| {
            let id = gpui_kit::SharedString::from(format!("sent-{}-0-0", saved[0].id));
            assert!(window.try_find(id).is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn sends_images_only_to_models_that_see(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let photo = temp.path().join("cat.png");
        image::RgbImage::new(64, 32).save(&photo).unwrap();
        let data = temp.path().join("chats");
        let (window, app) = open(cx, &data, vec![EYES, REPLY, TITLE]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;

        attach(cx, window, &app, vec![photo]).await;
        type_and_send(cx, window, "What is it?");
        cx.read(|cx| {
            let app = app.read(cx);
            assert!(app.chats.is_empty());
            let problem = app.attachment_problem().unwrap();
            assert!(problem.starts_with("blind can’t see images"), "{problem}");
        });

        cx.update(|cx| app.update(cx, |app, _| app.selected = Some("eyes:latest".into())));
        cx.update_window(window.into(), |_, window, cx| {
            assert_eq!(app.read(cx).attachment_problem(), None);
            window.press("enter", cx);
        })
        .unwrap();
        wait(cx, window, &app, settled).await;
        let store = Store::new(data);
        let chat = store.load().remove(0);
        let file = chat.messages[0].attachments[0].image().unwrap();
        let path = crate::store::attachment_path(&store.attachments_dir(), file);
        assert_eq!(image::image_dimensions(&path).unwrap(), (64, 32));
        let id = gpui_kit::SharedString::from(format!("sent-{}-0-0", chat.id));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(id).bounds().size, size(px(140.), px(140.)));
            app.update(cx, |app, cx| app.delete_chat(&chat.id, window, cx));
        })
        .unwrap();
        assert!(!path.exists());
    }

    #[gpui_kit::test]
    async fn attachments_fit_the_smallest_window(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let files: Vec<_> = (0..12)
            .map(|ix| {
                let path = temp
                    .path()
                    .join(format!("a file with a long name {ix}.txt"));
                std::fs::write(&path, "hi").unwrap();
                path
            })
            .collect();
        let (window, app) = open(cx, &temp.path().join("chats"), vec![MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        cx.simulate_window_resize(window.into(), size(px(640.), px(400.)));
        attach(cx, window, &app, files).await;
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).drafts.len(), 12);
            let composer = window.find("composer").bounds();
            assert!(composer.top() >= px(44.) && composer.bottom() <= px(392.));
            for id in ["attachments", "attach", "send"] {
                let bounds = window.find(id).bounds();
                assert!(
                    bounds.left() >= composer.left()
                        && bounds.right() <= composer.right()
                        && bounds.bottom() <= composer.bottom(),
                    "{id}: {bounds:?} {composer:?}"
                );
            }
        })
        .unwrap();
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn makes_pictures_from_attached_images(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (photo, notes) = (temp.path().join("cat.png"), temp.path().join("notes.txt"));
        image::RgbImage::new(64, 32).save(&photo).unwrap();
        std::fs::write(&notes, "hi").unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS]).await;
        pick(cx, window, &app, "image/z-image-turbo");
        assert!(!shows(cx, window, "attach"));
        pick(cx, window, &app, "image/flux2-klein-4b");

        attach(cx, window, &app, vec![photo, notes]).await;
        type_and_send(cx, window, "Make it blue");
        cx.read(|cx| assert!(app.read(cx).chats.is_empty()));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("remove-attachment", 1_usize), cx);
            window.press("enter", cx);
        })
        .unwrap();
        wait(cx, window, &app, settled).await;
        cx.read(|cx| {
            let chat = &app.read(cx).chats[0];
            assert!(chat.error.is_none(), "{:?}", chat.error);
            assert_eq!(pictures(app.read(cx)).len(), 1);
        });
        let request = &image_requests(temp.path())[0];
        assert_eq!(request["images"].as_array().unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn stops_retries_and_deletes_pictures(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS]).await;
        pick(cx, window, &app, "image/flux2-klein-4b");

        type_and_send(cx, window, "slow");
        wait(cx, window, &app, |app, _| {
            let drawing = app.chats.first().and_then(|chat| chat.drawing.as_ref());
            drawing.is_some_and(|d| d.progress.fraction == Some(0.25))
        })
        .await;
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let id = app.read(cx).chats[0].data.id.clone();
            let id = gpui_kit::SharedString::from(format!("drawing-{id}-1"));
            assert!(window.try_find(id).is_some());
            window.click("stop", cx);
        })
        .unwrap();
        cx.read(|cx| {
            let chat = &app.read(cx).chats[0];
            assert!(chat.reply.is_none() && chat.drawing.is_none() && chat.error.is_none());
            assert_eq!(chat.data.messages.len(), 1);
        });

        type_and_send(cx, window, "bad");
        wait(cx, window, &app, settled).await;
        cx.update_window(window.into(), |_, window, cx| {
            let chat = &app.read(cx).chats[0];
            assert_eq!(chat.error.as_deref(), Some("No luck."));
            window.render_frame(cx);
            assert!(window.try_find("retry-reply").is_some());
        })
        .unwrap();

        type_and_send(cx, window, "A cat");
        wait(cx, window, &app, settled).await;
        let store = Store::new(temp.path().join("chats"));
        let picture = cx.read(|cx| pictures(app.read(cx)).remove(0));
        // The stand-in works outside the store's folder, as nothing here loads
        // the file, so put one where the app would have it.
        let path = store.picture_path(&picture);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                let id = app.chats[0].data.id.clone();
                app.delete_chat(&id, window, cx);
            });
        })
        .unwrap();
        assert!(!path.exists());
        assert!(store.load().is_empty());
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn offers_image_models_without_ollama(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![FAILURE]).await;
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.selected.as_deref(), Some("image/flux2-klein-4b"));
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("retry-models").is_some());
        })
        .unwrap();

        // One that isn't there yet can be downloaded, but not used.
        pick(cx, window, &app, "image/z-image-turbo");
        cx.update_window(window.into(), |_, window, cx| {
            window.input("A cat", cx);
            window.press("enter", cx);
            assert!(app.read(cx).chats.is_empty());
            window.render_frame(cx);
            assert!(window.try_find("send").is_none());
            window.click("download-model", cx);
            window.render_frame(cx);
            assert!(window.try_find("download").is_some());
        })
        .unwrap();
        wait(cx, window, &app, |app, _| app.download.is_none()).await;
        assert_eq!(image_requests(temp.path())[0]["action"], "download");
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.download_error, None);
            assert_eq!(app.selected.as_deref(), Some("image/z-image-turbo"));
        });
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn picks_a_model_above_the_prompt(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS; 5]).await;
        let answered = |app: &ChatApp, _: &gpui_kit::App| app.models_request.is_none();
        let dialog = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| window.has_active_dialog(cx))
                .unwrap()
        };
        let types = |cx: &mut TestAppContext, text: &str, expected: &str| {
            cx.update_window(window.into(), |_, window, cx| {
                window.input(text, cx);
                assert_eq!(app.read(cx).input.read(cx).value(), expected);
            })
            .unwrap();
        };

        click(cx, window, "model-picker");
        wait(cx, window, &app, answered).await;
        assert!(shows(cx, window, "pick-a:latest"));
        click(cx, window, "pick-b:7b");
        assert!(!shows(cx, window, "picker") && !dialog(cx));
        cx.read(|cx| assert_eq!(app.read(cx).selected.as_deref(), Some("b:7b")));
        types(cx, "Hello", "Hello");

        // The arrow keys go through the list, and stay in it.
        for (keys, expected) in [
            (["down", "down", "up", "enter"], "a:latest"),
            (["down", "up", "down", "enter"], "b:7b"),
        ] {
            click(cx, window, "model-picker");
            wait(cx, window, &app, answered).await;
            for key in keys {
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.press(key, cx);
                })
                .unwrap();
                cx.run_until_parked();
            }
            assert!(!shows(cx, window, "picker"));
            cx.read(|cx| assert_eq!(app.read(cx).selected.as_deref(), Some(expected)));
        }

        // Escape changes nothing, and gives the focus back too.
        click(cx, window, "model-picker");
        wait(cx, window, &app, answered).await;
        cx.update_window(window.into(), |_, window, cx| window.press("escape", cx))
            .unwrap();
        cx.run_until_parked();
        assert!(!shows(cx, window, "picker"));
        types(cx, " you", "Hello you");

        // An image model that isn't there leads to where it can be had.
        for (id, seen) in [
            ("pick-image/z-image-turbo", "get-image/z-image-turbo"),
            ("manage-models", "model-a:latest"),
        ] {
            click(cx, window, "model-picker");
            wait(cx, window, &app, answered).await;
            click(cx, window, id);
            assert!(!shows(cx, window, "picker") && dialog(cx));
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let (top, bottom) = {
                    let list = window.find("models").bounds();
                    (list.top(), list.bottom())
                };
                let bounds = window.find(seen).bounds();
                assert!(bounds.top() >= top && bounds.top() < bottom, "{bounds:?}");
                window.press("escape", cx);
            })
            .unwrap();
            cx.run_until_parked();
            assert!(!dialog(cx));
        }
        cx.read(|cx| assert_eq!(app.read(cx).selected.as_deref(), Some("b:7b")));
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn library_shows_the_pictures_of_every_chat(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS]).await;
        click(cx, window, "open-library");
        assert!(shows(cx, window, "library") && !shows(cx, window, "composer"));
        click(cx, window, "open-library");
        assert!(!shows(cx, window, "library") && shows(cx, window, "composer"));

        pick(cx, window, &app, "image/flux2-klein-4b");
        for prompt in ["A fox", "A cat"] {
            click(cx, window, "new-chat");
            type_and_send(cx, window, prompt);
            wait(cx, window, &app, settled).await;
        }
        // The stand-in worker leaves its pictures elsewhere.
        let store = Store::new(temp.path().join("chats"));
        let chats = store.load();
        let files: Vec<_> = chats
            .iter()
            .flat_map(|chat| chat.pictures().cloned())
            .collect();
        assert_eq!(files.len(), 2);
        std::fs::create_dir_all(store.pictures_dir()).unwrap();
        for picture in &files {
            let path = store.picture_path(picture);
            image::RgbImage::new(64, 64).save(path).unwrap();
        }

        click(cx, window, "open-library");
        wait(cx, window, &app, |app, _| app.thumbnails.len() == 2).await;
        assert!(files.iter().all(|p| store.thumbnail_path(p).is_file()));
        let tile = gpui_kit::SharedString::from(format!("tile-{}", files[1].file));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(tile, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.page, super::Page::Chat);
            assert_eq!(app.current.as_ref(), Some(&chats[1].id));
        });

        // A deleted chat takes its picture and thumbnail along, and leaves
        // the library open.
        click(cx, window, "open-library");
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| app.delete_chat(&chats[1].id, window, cx));
        })
        .unwrap();
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.library.len(), 1);
            assert_eq!(app.page, super::Page::Library);
        });
        assert!(!store.thumbnail_path(&files[1]).exists());
    }

    #[gpui_kit::test]
    async fn picking_a_model_returns_to_the_prompt(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().into());
        let mut old = Conversation::new("Old", "a:latest".into());
        old.push(Role::User, "Old".into());
        store.save(&old).unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, MODELS, MODELS]);
        wait(cx, window, &app, |app, _| app.selected.is_some()).await;
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_chat(Some(old.id.clone()), window, cx)
            });
        })
        .unwrap();

        open_models(cx, window);
        wait(cx, window, &app, |app, _| app.models_request.is_none()).await;
        click(cx, window, "use-b:7b");
        cx.update_window(window.into(), |_, window, cx| {
            assert!(!window.has_active_dialog(cx));
            window.input("Hello", cx);
            let app = app.read(cx);
            assert_eq!(app.selected.as_deref(), Some("b:7b"));
            assert_eq!(app.input.read(cx).value(), "Hello");
        })
        .unwrap();
        // The open chat remembers it.
        assert_eq!(store.load()[0].model, "b:7b");

        // So does closing it without picking one.
        open_models(cx, window);
        click(cx, window, "models-done");
        cx.update_window(window.into(), |_, window, cx| {
            window.input(" you", cx);
            assert_eq!(app.read(cx).input.read(cx).value(), "Hello you");
        })
        .unwrap();
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn downloads_and_removes_image_models(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![FAILURE, FAILURE]).await;
        pick(cx, window, &app, "image/flux2-klein-4b");
        open_models(cx, window);
        wait(cx, window, &app, |app, _| app.models_request.is_none()).await;
        // They come after how to get Ollama.
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-1000.)));
            window.scroll("models", down, cx);
        })
        .unwrap();
        assert!(!shows(cx, window, "use-image/flux2-klein-4b"));
        assert!(!shows(cx, window, "use-image/z-image-turbo"));

        click(cx, window, "get-image/z-image-turbo");
        wait(cx, window, &app, |app, _| app.download.is_none()).await;
        assert_eq!(image_requests(temp.path())[0]["action"], "download");

        // Removing asks first, and can be called off.
        let flux = temp.path().join("models/flux2-klein-4b");
        click(cx, window, "remove-image/flux2-klein-4b");
        cx.update_window(window.into(), |_, window, cx| window.press("escape", cx))
            .unwrap();
        cx.run_until_parked();
        assert!(flux.exists());
        click(cx, window, "remove-image/flux2-klein-4b");
        click(cx, window, "ok");
        wait(cx, window, &app, |app, _| {
            app.removing.is_none() && app.installed.is_empty()
        })
        .await;
        assert!(!flux.exists());
        cx.read(|cx| assert!(app.read(cx).download_error.is_none()));
        // It is still selected, but has to be downloaded to be used again.
        assert!(shows(cx, window, "get-image/flux2-klein-4b"));
        click(cx, window, "models-done");
        assert!(shows(cx, window, "download-model"));
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn models_fit_every_window(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS, MODELS]).await;
        open_models(cx, window);
        wait(cx, window, &app, |app, _| app.models_request.is_none()).await;
        for (width, height, in_a_row) in [(1200., 800., true), (640., 400., false)] {
            cx.simulate_window_resize(window.into(), size(px(width), px(height)));
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                for id in ["close-models", "models-done"] {
                    let bounds = window.find(id).bounds();
                    assert!(
                        bounds.top() >= px(0.)
                            && bounds.bottom() <= px(height)
                            && bounds.right() <= px(width),
                        "{id}: {bounds:?}"
                    );
                }
                let [a, b] = ["model-a:latest", "model-b:7b"].map(|id| window.find(id).bounds());
                assert_eq!(a.top() == b.top(), in_a_row, "{a:?} {b:?}");
                assert!(a.left() >= px(0.) && b.right() <= px(width));
            })
            .unwrap();
        }
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn image_prompt_fits_the_smallest_window(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS]).await;
        pick(cx, window, &app, "image/flux2-klein-4b");
        type_and_send(cx, window, "A cat");
        wait(cx, window, &app, settled).await;
        cx.simulate_window_resize(window.into(), size(px(640.), px(400.)));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let composer = window.find("composer").bounds();
            assert!(composer.right() <= px(640.) && composer.bottom() <= px(400.));
            let picker = window.find("model-picker").bounds();
            for id in ["image-style", "image-shape", "edit-last", "send"] {
                assert!(!window.find(id).bounds().intersects(&picker), "{id}");
                let bounds = window.find(id).bounds();
                assert!(
                    bounds.left() >= composer.left() && bounds.right() <= composer.right(),
                    "{id}: {bounds:?} {composer:?}"
                );
            }
        })
        .unwrap();
    }
}
