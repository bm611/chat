//! The window: chat history on the left, the open conversation on the right.

use std::{path::PathBuf, time::Duration};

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
        progress::Progress as ProgressBar,
        scroll::ScrollableElement as _,
        searchable_list::{SearchableListItem, SearchableVec},
        select::{Select, SelectEvent, SelectState},
        spinner::Spinner,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use jiff::{Timestamp, civil::Date, tz::TimeZone};

use crate::{
    KEY_CONTEXT, NewChat, OpenSettings, SearchChats, StopGenerating, ToggleSidebar,
    images::{self, ImageModel, ImageRequest, Job, Progress, STYLES, Shape, Studio, Style},
    markdown,
    ollama::{ChatEvent, ModelInfo, Ollama},
    store::{Conversation, Picture, ReplyStats, Role, Search, Store, now_millis},
    theme::{ACTIVE_ROW, BUBBLE, COMPOSER, DISPLAY_FONT, HOVERED_ROW, IDLE},
    web::{self, Exa},
    widgets::{chip, icon_button, logo, main_button, model_glyph},
};

const CONTENT_WIDTH: Pixels = px(768.);
const SIDEBAR_WIDTH: Pixels = px(260.);
const HEADER_HEIGHT: Pixels = px(44.);
const LABEL_SIZE: Pixels = px(12.5);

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

const COMPOSER_WIDTH: Pixels = px(820.);
/// The prompt has room for this many lines even when it is empty.
const MIN_PROMPT_ROWS: usize = 2;
/// The prompt grows with its text up to this many lines, then scrolls.
const MAX_PROMPT_ROWS: usize = 10;
/// The shorter side of a picture in a chat.
const PICTURE_SIZE: f32 = 440.;
/// How long an image model stays in memory after its last use.
const STUDIO_REST: Duration = Duration::from_secs(120);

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

/// A model in the picker, showing its metadata beneath its name.
#[derive(Clone)]
enum ModelItem {
    Chat(ModelInfo),
    Image {
        key: String,
        model: &'static ImageModel,
        installed: bool,
    },
}

impl ModelItem {
    fn details(&self) -> Option<String> {
        match self {
            Self::Chat(info) => info.details_line(),
            Self::Image {
                model, installed, ..
            } => Some(if *installed {
                format!("Images · {}", model.subtitle)
            } else {
                format!("Images · Not downloaded · {}", model.size_label())
            }),
        }
    }
}

impl SearchableListItem for ModelItem {
    type Value = String;

    fn title(&self) -> SharedString {
        match self {
            Self::Chat(info) => display_name(&info.name).to_string().into(),
            Self::Image { model, .. } => model.name.clone().into(),
        }
    }

    fn value(&self) -> &String {
        match self {
            Self::Chat(info) => &info.name,
            Self::Image { key, .. } => key,
        }
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .min_w_0()
            .py(px(3.))
            .gap(px(10.))
            .items_center()
            .child(model_glyph(self.value(), 30.))
            .child(
                v_flex()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.5))
                            .font_medium()
                            .child(self.title()),
                    )
                    .when_some(self.details(), |this, details| {
                        this.child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(15.))
                                .text_color(cx.theme().muted_foreground)
                                .child(details),
                        )
                    }),
            )
    }
}

/// A model's name as shown. Ollama's default tag says nothing, so it is left out.
fn display_name(name: &str) -> &str {
    name.strip_suffix(":latest").unwrap_or(name)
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
    download_error: Option<SharedString>,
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
    /// The models in the picker, to tell whether a refresh changed anything.
    model_list: Vec<ModelInfo>,
    /// The request for models in flight. Dropping it ignores the answer.
    models_request: Option<Task<()>>,
    model_menu_open: bool,
    model_select: Entity<SelectState<SearchableVec<ModelItem>>>,
    input: Entity<TextareaState>,
    scroller: Entity<MessageScrollerState>,
    sidebar_open: bool,
    search_open: bool,
    search: Entity<InputState>,
    settings_open: bool,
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

        let model_select =
            cx.new(|cx| SelectState::new(SearchableVec::new(Vec::new()), None, window, cx));
        // The picker doesn't say when its menu opens, but it hands focus to
        // another handle while it is open.
        let closed_focus = model_select.focus_handle(cx);
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(MIN_PROMPT_ROWS, MAX_PROMPT_ROWS)
                .submit_on_enter(true)
                .placeholder("Ask anything")
        });
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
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

        let _subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.subscribe_in(
                &model_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<ModelItem>>, window, cx| {
                    let SelectEvent::Confirm(Some(model)) = event else {
                        return;
                    };
                    this.download_error = None;
                    // Ready to type, once the menu has let go of the focus.
                    let input = this.input.clone();
                    window.defer(cx, move |window, cx| {
                        input.update(cx, |input, cx| input.focus(window, cx))
                    });
                    cx.notify();
                    if let Some(id) = this.current.clone()
                        && let Some(chat) = this.chat_mut(&id)
                    {
                        chat.data.model = model.clone();
                        this.save(&id, cx);
                    }
                },
            ),
            // Follow the system between light and dark.
            cx.observe_window_appearance(window, |_, window, cx| {
                Theme::sync_system_appearance(Some(window), cx)
            }),
            // Look for newly installed models whenever the menu opens.
            cx.observe_in(&model_select, window, move |this, select, window, cx| {
                let open = select.focus_handle(cx) != closed_focus;
                if open && !this.model_menu_open {
                    this.refresh_models(window, cx);
                }
                this.model_menu_open = open;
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
            shape: Shape::default(),
            style: None,
            edit_last: true,
            chats,
            current: None,
            models: Models::Loading,
            model_list: Vec::new(),
            models_request: None,
            model_menu_open: false,
            model_select,
            input,
            scroller,
            sidebar_open: true,
            search_open: false,
            search,
            settings_open: false,
            settings_host,
            settings_status: None,
            this: cx.weak_entity(),
            placeholder: "Ask anything",
            _subscriptions,
        };
        this.load_models(window, cx);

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
        if self.settings_open {
            self.settings_open = false;
            self.input.update(cx, |input, cx| input.focus(window, cx));
        } else {
            let host = self.saved_host();
            self.settings_host
                .update(cx, |input, cx| input.set_value(host, window, cx));
            self.settings_status = None;
            self.settings_open = true;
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
                self.load_models(window, cx);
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

    fn selected_model(&self, cx: &App) -> Option<String> {
        self.model_select.read(cx).selected_value().cloned()
    }

    /// The selected model, if it is one that makes images.
    fn image_model(&self, cx: &App) -> Option<&'static ImageModel> {
        images::find(self.model_select.read(cx).selected_value()?)
    }

    /// The picture that the next prompt could change.
    fn editable_picture(&self, cx: &App) -> Option<&Picture> {
        self.image_model(cx).filter(|m| m.supports_editing)?;
        self.current_chat()?.data.pictures().next_back()
    }

    fn can_send(&self, cx: &App) -> bool {
        !self.is_replying()
            && self.selected_model(cx).is_some()
            && self
                .image_model(cx)
                .is_none_or(|model| self.installed.contains(&model))
            && !self.input.read(cx).value().trim().is_empty()
    }

    fn load_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.models = Models::Loading;
        cx.notify();
        self.fetch_models(false, window, cx);
    }

    /// Ask for the models again without disturbing what is on screen.
    fn refresh_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.models_request.is_none() {
            self.fetch_models(true, window, cx);
        }
    }

    /// Replaces any request in flight, which may be for a previous host.
    fn fetch_models(&mut self, quiet: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ollama = self.ollama.clone();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || tx.send(ollama.models()));
        self.models_request = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.await else { return };
            this.update_in(cx, |this, window, cx| {
                this.models_request = None;
                match result {
                    Ok(models) => {
                        this.models = Models::Ready;
                        // Leave an unchanged menu alone, so it doesn't jump.
                        if !quiet
                            || models != this.model_list
                            || this.installed_models() != this.installed
                        {
                            this.set_models(models, quiet, window, cx);
                        }
                    }
                    // A list already shown is better than an error.
                    Err(_) if quiet && !this.model_list.is_empty() => {}
                    Err(err) => {
                        this.models = Models::Failed(err.to_string().into());
                        // Making images doesn't take Ollama.
                        if this.studio.is_some() {
                            this.set_models(Vec::new(), quiet, window, cx);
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

    /// Fill the picker with Ollama's `models`, then the ones for images.
    fn set_models(
        &mut self,
        models: Vec<ModelInfo>,
        quiet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_list = models.clone();
        let previous = self.selected_model(cx);
        self.installed = self.installed_models();
        let mut items: Vec<ModelItem> = models.into_iter().map(ModelItem::Chat).collect();
        if self.studio.is_some() {
            items.extend(images::models().iter().map(|model| ModelItem::Image {
                key: model.key(),
                model,
                installed: self.installed.contains(&model),
            }));
        }
        self.model_select.update(cx, |select, cx| {
            select.set_items(SearchableVec::new(items), window, cx);
        });
        // Selecting scrolls the menu, so a quiet refresh only does it when
        // the selected model is gone.
        if !quiet || self.selected_model(cx).is_none() {
            self.select_model(previous, window, cx);
        }
    }

    /// Show the open chat's model. A new chat keeps `preferred`, then falls
    /// back to the last model used, then to the first one installed.
    fn select_model(
        &mut self,
        preferred: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let candidates: Vec<String> = match self.current_chat() {
            Some(chat) => vec![chat.data.model.clone()],
            None => preferred
                .into_iter()
                .chain(self.chats.first().map(|c| c.data.model.clone()))
                .collect(),
        };
        let is_new_chat = self.current.is_none();
        self.model_select.update(cx, |select, cx| {
            for model in &candidates {
                select.set_selected_value(model, window, cx);
                if select.selected_value().is_some() {
                    return;
                }
            }
            // An existing chat whose model was removed asks for a new choice.
            let first = is_new_chat.then(Default::default);
            select.set_selected_index(first, window, cx);
        });
    }

    fn open_chat(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        if self.current != id {
            let model = self.selected_model(cx);
            self.current = id;
            self.select_model(model, window, cx);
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
        let Some(model) = self.selected_model(cx) else {
            return;
        };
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
            None => Chat::new(Conversation::new(&text, model.to_string())),
        };
        chat.data.push(Role::User, text);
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
        let messages = chat.data.messages.clone();
        self.save(id, cx);
        let can_search = self
            .model_list
            .iter()
            .any(|info| info.name == model && info.can_use_tools());
        let exa = self.exa.clone().filter(|_| can_search);

        let (tx, mut rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            // Sending fails once the reply task is dropped, which hangs up.
            let result = ollama.chat(&model, &messages, exa.as_ref(), |event| {
                tx.unbounded_send(ReplyEvent::Progress(event)).is_ok()
            });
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
        let Some(chat) = self.chat_mut(id) else {
            return;
        };
        let Some(studio) = studio else {
            chat.error = Some("Image generation isn’t set up. Run scripts/setup-images.sh.".into());
            return cx.notify();
        };
        let Some(prompt) = chat.data.messages.last().map(|m| m.content.clone()) else {
            return;
        };
        chat.error = None;
        chat.titling = None;
        let edit = chat.data.pictures().next_back().cloned();
        let request = ImageRequest {
            model,
            prompt,
            style,
            shape,
            edit: edit.filter(|_| edit_last),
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
            chat.data.push(Role::Assistant, String::new());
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

    fn start_download(
        &mut self,
        model: &'static ImageModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = rx.next().await {
                let updated = this.update_in(cx, |this, window, cx| {
                    match event {
                        JobEvent::Progress(progress) => {
                            if let Some(download) = &mut this.download {
                                download.progress = progress;
                            }
                        }
                        JobEvent::Finished(result) => {
                            this.download_error = result.err().map(|err| err.to_string().into());
                            this.set_models(this.model_list.clone(), true, window, cx);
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
            let mut messages = chat.data.messages.iter();
            messages
                .find(|m| m.role == role && !m.content.is_empty())
                .map(|m| m.content.clone())
        };
        let (Some(question), Some(answer)) = (first(Role::User), first(Role::Assistant)) else {
            return;
        };
        let model = chat.data.model.clone();

        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            // The receiver goes with the task, which hangs up.
            let result = ollama.title(&model, &question, &answer, || !tx.is_canceled());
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
            self.store.delete_pictures(&chat.data);
        }
        if self.current.as_deref() == Some(id) {
            self.open_chat(None, window, cx);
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
        let title = if self.settings_open {
            Some(("Settings".to_string(), None))
        } else {
            self.current_chat().map(|chat| {
                let dot: Hsla = if chat.reply.is_some() {
                    cx.theme().primary
                } else {
                    rgb(IDLE).into()
                };
                (chat.data.title.clone(), Some(dot))
            })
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
                                        "Search chats",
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
            .children(title.map(|(title, dot)| {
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
                            .px(px(12.))
                            .gap(px(8.))
                            .items_center()
                            .rounded_full()
                            .bg(cx.theme().muted)
                            .text_size(LABEL_SIZE)
                            .font_medium()
                            .text_color(cx.theme().sidebar_foreground)
                            .children(dot.map(|dot| {
                                div().flex_shrink_0().size(px(7.)).rounded_full().bg(dot)
                            }))
                            .child(div().min_w_0().truncate().child(title)),
                    )
                    .child(
                        icon_button("header-new-chat", LucideIcon::SquarePen, cx)
                            .tooltip_with_action("New chat", &NewChat, Some(KEY_CONTEXT))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_chat(None, window, cx)
                            })),
                    )
            }))
    }

    /// The chats that match the search, under a heading for each date group.
    fn render_history(&self, query: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut chats: Vec<&Chat> = self
            .chats
            .iter()
            .filter(|chat| chat.data.title.to_lowercase().contains(query))
            .collect();
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.data.updated_at));
        let now = now_millis();
        // Falls back to UTC if the system's time zone can't be told.
        let zone = TimeZone::system();
        let mut shown = None;
        let mut items = Vec::new();
        for chat in chats {
            let group = DateGroup::of(chat.data.updated_at, now, &zone);
            if shown != Some(group) {
                shown = Some(group);
                items.push(
                    div()
                        .id(group.label())
                        .test_support()
                        .flex_shrink_0()
                        .pt(px(14.))
                        .pb(px(6.))
                        .px(px(10.))
                        .text_size(LABEL_SIZE)
                        .font_medium()
                        .text_color(cx.theme().sidebar_foreground)
                        .child(group.label())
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

        v_flex()
            .w(SIDEBAR_WIDTH)
            .flex_shrink_0()
            .h_full()
            .bg(cx.theme().sidebar)
            .pt(HEADER_HEIGHT + px(6.))
            .px(px(10.))
            .pb(px(10.))
            .gap(px(8.))
            .text_color(cx.theme().sidebar_foreground)
            .child(
                h_flex()
                    .px(px(8.))
                    .pb(px(8.))
                    .gap(px(10.))
                    .items_center()
                    .text_color(cx.theme().foreground)
                    .child(logo(22.))
                    .child(div().text_size(px(20.)).font_medium().child("Chat")),
            )
            .child(
                h_flex()
                    .id("new-chat")
                    .test_support()
                    .tab_index(0)
                    .role(gpui_kit::Role::Button)
                    .aria_label("New chat")
                    // Only as wide as what is in it.
                    .self_start()
                    .flex_shrink_0()
                    .h(px(32.))
                    .px(px(12.))
                    .gap(px(8.))
                    .items_center()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(cx.theme().secondary)
                    .hover(|this| this.bg(cx.theme().secondary_hover))
                    .text_size(px(13.))
                    .font_medium()
                    .text_color(cx.theme().foreground)
                    .child(Icon::new(LucideIcon::Plus).size(px(15.)))
                    .child("New chat")
                    .children(shortcut.map(|shortcut| {
                        div()
                            .id("new-chat-shortcut")
                            .test_support()
                            .flex_shrink_0()
                            .text_size(LABEL_SIZE)
                            .text_color(cx.theme().muted_foreground)
                            .child(shortcut.appearance(false))
                    }))
                    .on_click(cx.listener(|this, _, window, cx| this.open_chat(None, window, cx))),
            )
            .when(self.search_open, |this| {
                this.child(Input::new(&self.search).small().cleanable(true))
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
                div().flex_1().min_h_0().child(
                    v_flex()
                        .id("history")
                        .size_full()
                        .gap(px(2.))
                        .children(items)
                        .overflow_y_scrollbar(),
                ),
            )
            .child(
                row("open-settings")
                    .role(gpui_kit::Role::Button)
                    .aria_label("Settings")
                    .gap(px(8.))
                    .map(|this| {
                        if self.settings_open {
                            this.bg(ACTIVE_ROW.bg(cx)).text_color(cx.theme().foreground)
                        } else {
                            this.hover(|this| this.bg(HOVERED_ROW.bg(cx)))
                        }
                    })
                    .child(Icon::new(LucideIcon::Settings).size(px(16.)))
                    .child("Settings")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx))),
            )
    }

    fn render_row(&self, chat: &Chat, cx: &mut Context<Self>) -> impl IntoElement {
        let id = chat.data.id.clone();
        let is_active = self.current.as_ref() == Some(&id) && !self.settings_open;
        row(SharedString::from(format!("chat-{id}")))
            .group("chat-row")
            .role(gpui_kit::Role::Button)
            .aria_label(chat.data.title.clone())
            .map(|this| {
                if is_active {
                    this.bg(ACTIVE_ROW.bg(cx)).text_color(cx.theme().foreground)
                } else {
                    this.hover(|this| this.bg(HOVERED_ROW.bg(cx)))
                }
            })
            .child(
                div()
                    .id("chat-title")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(chat.data.title.clone()),
            )
            .when(chat.reply.is_some(), |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .ml(px(8.))
                        .child(Spinner::new().xsmall()),
                )
            })
            .child(
                // Takes no room until hovered, then the title makes way. It
                // needs an id for its hover to change the layout.
                div()
                    .id("delete-slot")
                    .flex()
                    .justify_end()
                    .flex_shrink_0()
                    .w_0()
                    .overflow_hidden()
                    .group_hover("chat-row", |this| this.w(px(28.)).mr(px(-4.)))
                    .child(
                        Button::new("delete-chat")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(LucideIcon::Trash))
                            .tooltip("Delete chat")
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.confirm_delete(id.clone(), window, cx);
                                }
                            })),
                    ),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| {
                    this.open_chat(Some(id.clone()), window, cx)
                }),
            )
    }

    fn render_message(&self, ix: usize, cx: &App) -> AnyElement {
        let Some(chat) = self.current_chat() else {
            return Empty.into_any_element();
        };
        let Some(message) = chat.data.messages.get(ix) else {
            return Empty.into_any_element();
        };
        let id = SharedString::from(format!("{}-{ix}", chat.data.id));
        let is_streaming = chat.reply.is_some() && ix + 1 == chat.data.messages.len();
        let body = match message.role {
            Role::User => v_flex()
                .items_end()
                .gap(px(4.))
                .child(
                    div()
                        .max_w(relative(0.8))
                        .px(px(16.))
                        .py(px(10.))
                        .rounded(px(22.))
                        .bg(BUBBLE.bg(cx))
                        .child(SelectableText::new(id.clone(), message.content.clone())),
                )
                .child(
                    h_flex().mr(px(-4.)).child(
                        Clipboard::new(SharedString::from(format!("copy-{id}")))
                            .xsmall()
                            .tooltip("Copy")
                            .value(message.content.clone()),
                    ),
                ),
            Role::Assistant => v_flex()
                .px(px(8.))
                .gap(px(12.))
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
                    this.child(
                        h_flex()
                            .ml(px(-4.))
                            .gap(px(6.))
                            .items_center()
                            .child(
                                Clipboard::new(SharedString::from(format!("copy-{id}")))
                                    .xsmall()
                                    .tooltip("Copy")
                                    .value(message.content.clone()),
                            )
                            .children(message.stats.and_then(|stats| stats.label()).map(|label| {
                                div()
                                    .id(SharedString::from(format!("stats-{id}")))
                                    .test_support()
                                    .text_size(LABEL_SIZE)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(label)
                            })),
                    )
                }),
        };
        h_flex()
            .w_full()
            .justify_center()
            .px(px(16.))
            .child(body.w_full().max_w(CONTENT_WIDTH))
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
        MessageScroller::new("messages", self.scroller.clone(), move |ix, _, cx| {
            app.read(cx).render_message(ix, cx)
        })
        .with_list_style(StyleRefinement::default().pt(px(28.)).pb(px(16.)))
        .flex_1()
        .min_h_0()
    }

    /// A new chat: a greeting, or what is wrong with Ollama.
    fn render_new_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_models = self.selected_model(cx).is_some();
        let (title, detail): (&str, SharedString) = match (&self.models, self.image_model(cx)) {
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
            (Models::Failed(error), None) => ("Ollama isn’t available", error.clone()),
            (Models::Ready, None) if !has_models => (
                "No models installed",
                "Install one in a terminal, for example: ollama pull llama3.2".into(),
            ),
            (Models::Ready, None) if self.studio.is_some() => (
                "What’s on your mind?",
                "Ask anything, or pick an image model to create a picture.".into(),
            ),
            (Models::Ready, None) => ("What’s on your mind?", "Ask anything below.".into()),
        };
        let needs_retry = match &self.models {
            Models::Loading => false,
            Models::Failed(_) => true,
            Models::Ready => !has_models,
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
            .when(needs_retry, |this| {
                this.child(
                    chip("retry-models", LucideIcon::RotateCw, "Try again", false, cx)
                        .mt(px(4.))
                        .on_click(cx.listener(|this, _, window, cx| this.load_models(window, cx))),
                )
            })
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let images: SharedString = match &self.studio {
            Some(studio) => format!(
                "Ready. Models are kept in {}, and an image goes when its chat is deleted.",
                studio.models_dir().display()
            )
            .into(),
            None => "Not set up. Run scripts/setup-images.sh, then reopen the app.".into(),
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
                            ),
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
        if self.editable_picture(cx).is_some() {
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
        if let Some(error) = &self.download_error {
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
        let image_model = self.image_model(cx);
        let missing = image_model.filter(|model| !self.installed.contains(model));
        let action = if self.is_replying() {
            chip("stop", LucideIcon::Square, "Stop", false, cx)
                .h(px(38.))
                .rounded(ButtonRounded::Size(px(19.)))
                .tooltip_with_action("Stop", &StopGenerating, Some(KEY_CONTEXT))
                .on_click(cx.listener(|this, _, _, cx| this.stop_reply(cx)))
        } else if let Some(model) = missing {
            let is_free = self.download.is_none();
            main_button("download-model", LucideIcon::Download, "Download", is_free)
                .disabled(!is_free)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.start_download(model, window, cx)),
                )
        } else {
            let can_send = self.can_send(cx);
            let (icon, label) = match image_model {
                Some(_) => (LucideIcon::Sparkle, "Generate"),
                None => (LucideIcon::ArrowUp, "Send"),
            };
            main_button("send", icon, label, can_send)
                .disabled(!can_send)
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        let options = match image_model {
            Some(_) => self.render_image_options(cx),
            None => Vec::new(),
        };
        let controls = h_flex()
            .flex_shrink_0()
            .items_end()
            .gap(px(8.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(8.))
                    // Centred on the taller button beside them.
                    .pb(px(3.))
                    .children(options),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(px(38.))
                    .gap(px(10.))
                    .items_center()
                    .child(
                        div()
                            .max_w(px(190.))
                            .text_color(cx.theme().sidebar_foreground)
                            .child(
                                Select::new(&self.model_select)
                                    .small()
                                    .appearance(false)
                                    .text_size(px(13.))
                                    .font_medium()
                                    .menu_width(px(340.))
                                    .placeholder("Select a model"),
                            ),
                    )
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
                            .gap(px(6.))
                            .px(px(12.))
                            .pt(px(12.))
                            .pb(px(12.))
                            .rounded(px(28.))
                            .border_1()
                            .border_color(COMPOSER.border(cx))
                            .bg(COMPOSER.bg(cx))
                            .child(
                                Textarea::new(&self.input)
                                    .appearance(false)
                                    .text_size(px(16.)),
                            )
                            .child(controls),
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
        .px(px(10.))
        .rounded(px(12.))
        .text_size(px(13.5))
        .cursor_pointer()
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
        let placeholder = match self.image_model(cx) {
            Some(_) if self.edit_last && self.editable_picture(cx).is_some() => {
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
            .relative()
            .size_full()
            .items_stretch()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(14.))
            .line_height(px(23.))
            .key_context(KEY_CONTEXT)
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
                        if self.settings_open {
                            this.child(self.render_settings(cx))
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
        component::ActiveTheme as _,
        px, size,
        test::{TestAppContextExt as _, TestWindowExt as _},
    };

    use jiff::{Timestamp, tz::TimeZone};

    use super::{ChatApp, SearchableListItem as _};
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

    fn open_model_menu(cx: &mut TestAppContext, window: WindowHandle<Root>, app: &Entity<ChatApp>) {
        cx.update_window(window.into(), |_, window, cx| {
            let select = app.read(cx).model_select.clone();
            select.update(cx, |select, cx| select.focus(window, cx));
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| assert!(app.read(cx).model_menu_open));
    }

    fn names(app: &ChatApp) -> Vec<&str> {
        app.model_list.iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn hides_only_the_latest_tag() {
        for (name, shown) in [
            ("lfm3:latest", "lfm3"),
            ("lfm3", "lfm3"),
            ("qwen3:7b", "qwen3:7b"),
            ("hf.co/a/b:latest", "hf.co/a/b"),
        ] {
            assert_eq!(super::display_name(name), shown);
        }
        let item = super::ModelItem::Chat(crate::ollama::ModelInfo {
            name: "lfm3:latest".into(),
            ..Default::default()
        });
        assert_eq!(item.title(), "lfm3");
        assert_eq!(item.value(), "lfm3:latest");
    }

    #[gpui_kit::test]
    async fn opening_the_model_menu_refreshes_it(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        // Each response answers one request, so an extra one would show.
        let (window, app) = open(
            cx,
            temp.path(),
            vec![MODELS, MORE_MODELS, FAILURE, MODELS, MODELS],
        );
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;
        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                app.select_model(Some("b:7b".into()), window, cx)
            });
        })
        .unwrap();
        let close = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.press("escape", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.read(|cx| assert!(!app.read(cx).model_menu_open));
        };
        let answered = |app: &ChatApp, _: &gpui_kit::App| app.models_request.is_none();

        open_model_menu(cx, window, &app);
        cx.read(|cx| {
            let app = app.read(cx);
            assert!(app.models_request.is_some());
            assert!(matches!(app.models, super::Models::Ready));
        });
        wait(cx, window, &app, answered).await;
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(names(app), ["c:latest", "a:latest", "b:7b"]);
            assert_eq!(app.selected_model(cx).as_deref(), Some("b:7b"));
            assert!(app.model_menu_open);
        });

        // A failed refresh keeps the list.
        close(cx);
        open_model_menu(cx, window, &app);
        wait(cx, window, &app, answered).await;
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(names(app).len(), 3);
            assert!(matches!(app.models, super::Models::Ready));
            assert_eq!(app.selected_model(cx).as_deref(), Some("b:7b"));
        });

        // A removed model leaves the list.
        close(cx);
        open_model_menu(cx, window, &app);
        wait(cx, window, &app, answered).await;
        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(names(app), ["a:latest", "b:7b"]);
            assert_eq!(app.selected_model(cx).as_deref(), Some("b:7b"));
        });

        // Clicking opens it too, and an unchanged list leaves it open.
        close(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("input", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| assert!(app.read(cx).models_request.is_some()));
        wait(cx, window, &app, answered).await;
        cx.read(|cx| {
            let app = app.read(cx);
            assert!(app.model_menu_open);
            assert_eq!(app.selected_model(cx).as_deref(), Some("b:7b"));
        });
    }

    #[gpui_kit::test]
    async fn a_new_host_outdates_a_refresh(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, MORE_MODELS]);
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            app.update(cx, |app, cx| {
                app.refresh_models(window, cx);
                app.ollama = Ollama::new(&serve(vec![(
                    "200 OK",
                    r#"{"models":[{"name":"d:latest"}]}"#,
                )]));
                app.load_models(window, cx);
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
        check(cx, &["retry-models", "composer"]);

        cx.update_window(window.into(), |_, window, cx| {
            window.click("retry-models", cx)
        })
        .unwrap();
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;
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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let row = window.find(id.clone()).bounds();
            let title = window.within(id.clone()).find("chat-title").bounds();
            // All of the row but its padding.
            assert_eq!(title.size.width, row.size.width - px(20.));

            window.hover(id.clone(), cx);
            window.render_frame(cx);
            window.render_frame(cx);
            let title = window.within(id.clone()).find("chat-title").bounds();
            let delete = window.within(id.clone()).find("delete-chat").bounds();
            assert!(title.right() <= delete.left(), "{title:?} {delete:?}");
            assert!(delete.right() <= row.right(), "{delete:?} {row:?}");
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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            // A new chat has no title.
            assert!(window.try_find("header-title").is_none());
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
    async fn new_chat_button_shows_its_shortcut(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS]);
        cx.update(|cx| {
            cx.bind_keys([KeyBinding::new("cmd-n", NewChat, Some(KEY_CONTEXT))]);
        });
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;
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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
            assert_eq!(app.chats[0].data.title, "Hi there");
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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

        type_and_send(cx, window, "Hi there");
        wait(cx, window, &app, settled).await;
        cx.read(|cx| {
            let chat = &app.read(cx).chats[0];
            assert_eq!(chat.data.title, "Hi there");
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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;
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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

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
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("open-settings", cx);
            window.render_frame(cx);
            assert!(app.read(cx).settings_open);
            assert!(window.try_find("save-settings").is_some());
            window.click("open-settings", cx);
            window.render_frame(cx);
            assert!(window.try_find("save-settings").is_none());
        })
        .unwrap();
        cx.read(|cx| assert!(!app.read(cx).settings_open));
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
        wait(cx, window, &app, |app, cx| {
            app.selected_model(cx).as_deref() == Some("b:7b")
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
            app.update(cx, |app, cx| app.select_model(Some(key.into()), window, cx));
            window.render_frame(cx);
        })
        .unwrap();
        cx.read(|cx| assert_eq!(app.read(cx).selected_model(cx).as_deref(), Some(key)));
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
            let selected = app.read(cx).selected_model(cx);
            assert_eq!(selected.as_deref(), Some("a:latest"));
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
            assert_eq!(
                app.selected_model(cx).as_deref(),
                Some("image/flux2-klein-4b")
            );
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
            assert_eq!(
                app.selected_model(cx).as_deref(),
                Some("image/z-image-turbo")
            );
        });
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    async fn picking_a_model_returns_to_the_prompt(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open_with_images(cx, temp.path(), vec![MODELS, MODELS]).await;
        open_model_menu(cx, window, &app);
        wait(cx, window, &app, |app, _| app.models_request.is_none()).await;
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.input("Hello", cx);
            let app = app.read(cx);
            assert_eq!(app.selected_model(cx).as_deref(), Some("b:7b"));
            assert_eq!(app.input.read(cx).value(), "Hello");
        })
        .unwrap();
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
            for id in ["image-style", "image-shape", "edit-last", "send"] {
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
