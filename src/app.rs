//! The window: chat history on the left, the open conversation on the right.

use std::time::Duration;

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
        message_scroller::{MessageScroller, MessageScrollerState},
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
    KEY_CONTEXT, NewChat, OpenSettings, SearchChats, StopGenerating, ToggleSidebar, markdown,
    ollama::{ChatEvent, ModelInfo, Ollama},
    store::{Conversation, ReplyStats, Role, Search, Store, now_millis},
    theme::{ACTIVE_ROW, BUBBLE, COMPOSER, HOVERED_ROW},
    web::{self, Exa},
};

const CONTENT_WIDTH: Pixels = px(768.);
const SIDEBAR_WIDTH: Pixels = px(261.);
const HEADER_HEIGHT: Pixels = px(40.);
const LABEL_SIZE: Pixels = px(12.5);
/// The gap between the content panel and the window's edges.
const PANEL_MARGIN: Pixels = px(8.);

/// Where the title bar's contents start, and where they do past the traffic
/// lights, which macOS hides in fullscreen.
const TITLE_BAR_PADDING: Pixels = px(12.);
const TRAFFIC_LIGHTS_PADDING: Pixels = px(80.);
/// The sidebar toggle and search buttons in the title bar.
const HEADER_BUTTONS_WIDTH: Pixels = px(54.);
/// Room for the three window buttons the title bar draws off macOS. Linux can
/// put them on either side.
const END_CONTROLS_WIDTH: Pixels = px(if cfg!(target_os = "macos") { 0. } else { 102. });
const START_CONTROLS_WIDTH: Pixels = px(if cfg!(target_os = "linux") { 102. } else { 0. });

/// The prompt is narrower in a new chat, where no messages line up with it.
const NEW_CHAT_WIDTH: Pixels = px(640.);
/// The height of the prompt's controls, and of a single line of text.
const COMPOSER_ROW: Pixels = px(32.);
/// The prompt grows with its text up to this many lines, then scrolls.
const MAX_PROMPT_ROWS: usize = 10;

/// A conversation, plus the state that only matters while the app is running.
struct Chat {
    data: Conversation,
    /// The reply being streamed. Dropping it stops the generation.
    reply: Option<Task<()>>,
    /// What the reply is searching the web for right now.
    searching: Option<SharedString>,
    /// The title being written. Dropping it cancels the request.
    titling: Option<Task<()>>,
    error: Option<SharedString>,
}

enum ReplyEvent {
    Progress(ChatEvent),
    Finished(anyhow::Result<ReplyStats>),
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
struct ModelItem(ModelInfo);

impl SearchableListItem for ModelItem {
    type Value = String;

    fn title(&self) -> SharedString {
        display_name(&self.0.name).to_string().into()
    }

    fn value(&self) -> &String {
        &self.0.name
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        v_flex().gap(px(1.)).child(self.title()).when_some(
            self.0.details_line(),
            |this, details| {
                this.child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(14.))
                        .text_color(cx.theme().muted_foreground)
                        .child(details),
                )
            },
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
    _subscriptions: Vec<Subscription>,
}

impl ChatApp {
    pub fn new(store: Store, ollama: Ollama, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let chats = store
            .load()
            .into_iter()
            .map(|data| Chat {
                data,
                reply: None,
                searching: None,
                titling: None,
                error: None,
            })
            .collect();

        let model_select =
            cx.new(|cx| SelectState::new(SearchableVec::new(Vec::new()), None, window, cx));
        // The picker doesn't say when its menu opens, but it hands focus to
        // another handle while it is open.
        let closed_focus = model_select.focus_handle(cx);
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, MAX_PROMPT_ROWS)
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
            cx.subscribe(
                &model_select,
                |this, _, event: &SelectEvent<SearchableVec<ModelItem>>, cx| {
                    let SelectEvent::Confirm(Some(model)) = event else {
                        return;
                    };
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

    fn can_send(&self, cx: &App) -> bool {
        !self.is_replying()
            && self.selected_model(cx).is_some()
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
                        if !quiet || models != this.model_list {
                            this.set_models(models, quiet, window, cx);
                        }
                    }
                    // A list already shown is better than an error.
                    Err(_) if quiet && !this.model_list.is_empty() => {}
                    Err(err) => this.models = Models::Failed(err.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn set_models(
        &mut self,
        models: Vec<ModelInfo>,
        quiet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_list = models.clone();
        let previous = self.selected_model(cx);
        let items: Vec<ModelItem> = models.into_iter().map(ModelItem).collect();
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
            None => Chat {
                data: Conversation::new(&text, model.to_string()),
                reply: None,
                searching: None,
                titling: None,
                error: None,
            },
        };
        chat.data.push(Role::User, text);
        let id = chat.data.id.clone();
        self.chats.insert(0, chat);
        self.current = Some(id.clone());
        self.start_reply(&id, cx);
    }

    /// Ask the model to answer the last message of a chat.
    fn start_reply(&mut self, id: &str, cx: &mut Context<Self>) {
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
            .pop_if(|last| last.role == Role::Assistant && last.content.is_empty());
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
            messages.find(|m| m.role == role).map(|m| m.content.clone())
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
        self.chats.retain(|chat| chat.data.id != id);
        if self.current.as_deref() == Some(id) {
            self.open_chat(None, window, cx);
        }
        cx.notify();
    }

    fn confirm_delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chat(&id) else { return };
        let title: SharedString = format!("“{}” will be deleted.", chat.data.title).into();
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

    /// The title bar: the sidebar buttons, which stay put, and the title of
    /// what the content panel shows.
    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon_button = |id: &'static str, icon: LucideIcon| {
            Button::new(id).ghost().small().icon(
                Icon::new(icon)
                    .size(px(16.))
                    .text_color(cx.theme().sidebar_foreground),
            )
        };
        let title = if self.settings_open {
            Some("Settings".to_string())
        } else {
            self.current_chat().map(|chat| chat.data.title.clone())
        };
        let panel_left = if self.sidebar_open {
            SIDEBAR_WIDTH
        } else {
            PANEL_MARGIN
        };
        let padding = if cfg!(target_os = "macos") && !window.is_fullscreen() {
            TRAFFIC_LIGHTS_PADDING
        } else {
            TITLE_BAR_PADDING
        };
        // Both sides of the title are inset alike, so it stays centred over
        // the panel while clearing the buttons and the window controls.
        let buttons_end = padding + START_CONTROLS_WIDTH + HEADER_BUTTONS_WIDTH;
        let inset = (buttons_end + PANEL_MARGIN - panel_left)
            .max(END_CONTROLS_WIDTH - PANEL_MARGIN)
            .max(PANEL_MARGIN);

        div()
            .relative()
            .flex_shrink_0()
            .child(
                TitleBar::new()
                    .h(HEADER_HEIGHT)
                    .pl(padding)
                    .bg(cx.theme().sidebar)
                    .child(
                        h_flex()
                            .h_full()
                            .w(HEADER_BUTTONS_WIDTH)
                            .gap(px(2.))
                            .items_center()
                            .child(
                                icon_button("toggle-sidebar", LucideIcon::PanelLeft)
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
                                icon_button("search-chats", LucideIcon::Search)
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
            // It takes no clicks, so the window still drags from here.
            .children(title.map(|title| {
                h_flex()
                    .absolute()
                    .top_0()
                    .h(HEADER_HEIGHT)
                    .left(panel_left + inset)
                    .right(PANEL_MARGIN + inset)
                    .justify_center()
                    .child(
                        div()
                            .id("header-title")
                            .test_support()
                            .min_w_0()
                            .truncate()
                            .text_size(px(15.))
                            .font_medium()
                            .text_color(cx.theme().sidebar_foreground)
                            .child(title),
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
                        .pt(px(12.))
                        .pb(px(4.))
                        .px(px(8.))
                        .text_size(LABEL_SIZE)
                        .text_color(cx.theme().muted_foreground)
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
        let is_new_chat = self.current.is_none() && !self.settings_open;
        let shortcut = Kbd::binding_for_action(&NewChat, Some(KEY_CONTEXT), window);

        v_flex()
            .w(SIDEBAR_WIDTH)
            .flex_shrink_0()
            .h_full()
            .px(px(8.))
            .pb(px(8.))
            .gap(px(8.))
            .text_color(cx.theme().sidebar_foreground)
            .child(
                row("new-chat")
                    .role(gpui_kit::Role::Button)
                    .aria_label("New chat")
                    .gap(px(8.))
                    .text_color(cx.theme().foreground)
                    .map(|this| {
                        if is_new_chat {
                            this.bg(ACTIVE_ROW.bg(cx))
                                .border_color(ACTIVE_ROW.border(cx))
                        } else {
                            this.hover(|this| this.bg(HOVERED_ROW.bg(cx)))
                        }
                    })
                    .child(Icon::new(LucideIcon::Plus).size(px(14.)))
                    .child(div().flex_1().min_w_0().truncate().child("New Chat"))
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
                        .px(px(8.))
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
                            this.bg(ACTIVE_ROW.bg(cx))
                                .border_color(ACTIVE_ROW.border(cx))
                                .text_color(cx.theme().foreground)
                        } else {
                            this.hover(|this| this.bg(HOVERED_ROW.bg(cx)))
                        }
                    })
                    .child(Icon::new(LucideIcon::Settings).size(px(14.)))
                    .child("Settings")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx))),
            )
    }

    fn render_row(&self, chat: &Chat, cx: &mut Context<Self>) -> impl IntoElement {
        let id = chat.data.id.clone();
        let is_active = self.current.as_ref() == Some(&id);
        row(SharedString::from(format!("chat-{id}")))
            .group("chat-row")
            .role(gpui_kit::Role::Button)
            .aria_label(chat.data.title.clone())
            .map(|this| {
                if is_active {
                    this.bg(ACTIVE_ROW.bg(cx))
                        .border_color(ACTIVE_ROW.border(cx))
                        .text_color(cx.theme().foreground)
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
                        .px(px(14.))
                        .py(px(8.))
                        .rounded(px(20.))
                        .border_1()
                        .border_color(BUBBLE.border(cx))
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
                .when(
                    is_streaming && (message.content.is_empty() || chat.searching.is_some()),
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
                .when(!is_streaming, |this| {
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

    fn render_messages(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let app = cx.entity();
        MessageScroller::new("messages", self.scroller.clone(), move |ix, _, cx| {
            app.read(cx).render_message(ix, cx)
        })
        .with_list_style(StyleRefinement::default().pt(px(28.)).pb(px(16.)))
        .flex_1()
        .min_h_0()
    }

    /// A new chat: a greeting, or what is wrong with Ollama, above the prompt.
    fn render_new_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_models = self.selected_model(cx).is_some();
        let (title, detail): (&str, SharedString) = match &self.models {
            Models::Loading => ("Connecting to Ollama…", "".into()),
            Models::Failed(error) => ("Ollama isn’t available", error.clone()),
            Models::Ready if !has_models => (
                "No models installed",
                "Install one in a terminal, for example: ollama pull llama3.2".into(),
            ),
            Models::Ready => ("What’s on your mind?", "".into()),
        };
        let needs_retry = !matches!(self.models, Models::Loading) && !has_models;
        let group = v_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(div().text_size(px(30.)).line_height(px(40.)).child(title))
            .when(!detail.is_empty(), |this| {
                this.child(
                    div()
                        .px_4()
                        .text_sm()
                        .text_center()
                        .text_color(cx.theme().muted_foreground)
                        .child(detail),
                )
            })
            .when(needs_retry, |this| {
                this.child(
                    Button::new("retry-models")
                        .mt_2()
                        .outline()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, window, cx| this.load_models(window, cx))),
                )
            })
            .child(self.render_composer(cx).w_full().pt(px(12.)));
        // The group sits a little above centre, 2:3 between the spacers. In a
        // window too short for it, the top gives way before the composer does.
        v_flex()
            .flex_1()
            .min_h_0()
            .justify_end()
            .child(div().flex_grow(2.))
            .child(group)
            .child(div().flex_grow(3.))
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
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
                                    .text_size(px(24.))
                                    .line_height(px(32.))
                                    .font_medium()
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
                            .p(px(16.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(border)
                            .child(
                                div()
                                    .text_size(LABEL_SIZE)
                                    .font_medium()
                                    .text_color(muted)
                                    .child("CONNECTION"),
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
                            .p(px(16.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(border)
                            .child(
                                div()
                                    .text_size(LABEL_SIZE)
                                    .font_medium()
                                    .text_color(muted)
                                    .child("STORAGE"),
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
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(border)
                                    .bg(cx.theme().muted)
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(px(12.))
                                    .child(data_dir),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap(px(6.))
                            .p(px(16.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(border)
                            .child(
                                div()
                                    .text_size(LABEL_SIZE)
                                    .font_medium()
                                    .text_color(muted)
                                    .child("ABOUT"),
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
                                    .child("A small desktop app for chatting with local Ollama models."),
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
                .rounded(cx.theme().radius)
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

    fn render_composer(&self, cx: &mut Context<Self>) -> Div {
        let action = if self.is_replying() {
            Button::new("stop")
                .primary()
                .icon(Icon::new(LucideIcon::Square).size(px(12.)))
                .tooltip_with_action("Stop", &StopGenerating, Some(KEY_CONTEXT))
                .on_click(cx.listener(|this, _, _, cx| this.stop_reply(cx)))
        } else {
            Button::new("send")
                .primary()
                .icon(Icon::new(LucideIcon::ArrowUp).size(px(16.)))
                .tooltip("Send")
                .disabled(!self.can_send(cx))
                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
        };
        let controls = h_flex()
            .flex_shrink_0()
            .max_w(relative(0.5))
            .h(COMPOSER_ROW)
            .gap(px(6.))
            .text_color(cx.theme().sidebar_foreground)
            .child(
                div().min_w_0().child(
                    Select::new(&self.model_select)
                        .small()
                        .appearance(false)
                        .menu_width(px(360.))
                        .placeholder("Select a model"),
                ),
            )
            .child(
                action
                    .flex_shrink_0()
                    .size(px(30.))
                    .rounded(ButtonRounded::Size(px(15.))),
            );
        let width = if self.current.is_some() {
            CONTENT_WIDTH
        } else {
            NEW_CHAT_WIDTH
        };

        v_flex()
            .items_center()
            .px(px(16.))
            .pb(px(10.))
            .pt(px(8.))
            .child(
                v_flex()
                    .w_full()
                    .max_w(width)
                    .gap(px(8.))
                    .children(self.render_error(cx))
                    .child(
                        // One line makes a pill. As the text grows, the
                        // controls stay level with its last line.
                        h_flex()
                            .id("composer")
                            .test_support()
                            .items_end()
                            .gap(px(8.))
                            .pl(px(10.))
                            .pr(px(9.))
                            .py(px(7.))
                            .rounded(px(24.))
                            .border_1()
                            .border_color(COMPOSER.border(cx))
                            .bg(COMPOSER.bg(cx))
                            .shadow_sm()
                            .child(
                                h_flex().flex_1().min_w_0().min_h(COMPOSER_ROW).child(
                                    Textarea::new(&self.input)
                                        .appearance(false)
                                        .text_size(px(15.)),
                                ),
                            )
                            .child(controls),
                    ),
            )
    }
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

/// A 32 px sidebar row. The border is always there, so showing it on the
/// active row doesn't shift the text.
fn row(
    id: impl Into<ElementId>,
) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement {
    h_flex()
        .id(id)
        .test_support()
        .tab_index(0)
        .flex_shrink_0()
        .w_full()
        .h(px(32.))
        .px(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(transparent_black())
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
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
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
            .child(self.render_header(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .when(self.sidebar_open, |this| {
                        this.child(self.render_sidebar(window, cx))
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .mr(PANEL_MARGIN)
                            .mb(PANEL_MARGIN)
                            .when(!self.sidebar_open, |this| this.ml(PANEL_MARGIN))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(cx.theme().sidebar_border)
                            .bg(cx.theme().background)
                            .map(|this| {
                                if self.settings_open {
                                    this.child(self.render_settings(cx))
                                } else if self.current.is_some() {
                                    this.child(self.render_messages(cx))
                                        .child(self.render_composer(cx))
                                } else {
                                    this.child(self.render_new_chat(cx))
                                }
                            }),
                    ),
            )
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
        let item = super::ModelItem(crate::ollama::ModelInfo {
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
                        bounds.top() >= px(40.) && bounds.bottom() <= px(392.),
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
            // All of the row but its padding and border.
            assert_eq!(title.size.width, row.size.width - px(18.));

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
    async fn header_keeps_its_buttons_and_centres_the_title(cx: &mut TestAppContext) {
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
            let open = window.find("header-title").bounds().center().x;
            // Over the panel, from the sidebar to 8 px short of the edge.
            assert!((open - px((261. + 992.) / 2.)).abs() <= px(1.), "{open:?}");

            window.click("toggle-sidebar", cx);
            window.render_frame(cx);
            assert!(!app.read(cx).sidebar_open);
            assert_eq!(window.find("toggle-sidebar").bounds(), toggle);
            assert_eq!(window.find("search-chats").bounds(), search);
            assert_eq!(window.find_all("toggle-sidebar").len(), 1);
            assert_eq!(window.find_all("search-chats").len(), 1);
            let closed = window.find("header-title").bounds().center().x;
            assert!((closed - px(500.)).abs() <= px(1.), "{closed:?}");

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
            assert!(title.right() <= px(632.), "{title:?}");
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
            assert!(button.right() - shortcut.right() < px(12.));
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
    async fn prompt_moves_down_once_the_chat_starts(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (window, app) = open(cx, temp.path(), vec![MODELS, REPLY, TITLE]);
        wait(cx, window, &app, |app, cx| app.selected_model(cx).is_some()).await;

        let bounds = |cx: &mut TestAppContext, id: &'static str| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.find(id).bounds()
            })
            .unwrap()
        };
        let centered = bounds(cx, "composer");
        // A little above the middle of the window.
        assert!(
            (centered.center().y - px(340.)).abs() < px(20.),
            "{centered:?}"
        );
        // The button spans the sidebar, inside its padding.
        assert_eq!(bounds(cx, "new-chat").size.width, px(245.));

        cx.update_window(window.into(), |_, window, cx| {
            window.input("Hi", cx);
            window.press("enter", cx);
        })
        .unwrap();
        wait(cx, window, &app, |app, _| app.chats[0].data.titled).await;
        let docked = bounds(cx, "composer");
        assert!(docked.bottom() > px(670.), "{docked:?}");
        // Both are a single line high, and the open chat's is as wide as its text.
        assert_eq!(docked.size.height, centered.size.height);
        assert!(centered.size.height < px(52.), "{centered:?}");
        assert!(docked.size.width >= centered.size.width);

        cx.update_window(window.into(), |_, window, cx| window.click("new-chat", cx))
            .unwrap();
        assert_eq!(bounds(cx, "composer"), centered);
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
            // Level with the text while there is one line.
            assert!((send.center().y - one.center().y).abs() <= px(1.));

            for _ in 0..3 {
                window.input("line", cx);
                window.press("shift-enter", cx);
            }
            window.render_frame(cx);
            window.render_frame(cx);
            let four = window.find("composer").bounds();
            let send = window.find("send").bounds();
            assert!(four.size.height > one.size.height + px(40.), "{four:?}");
            assert!(four.bottom() - send.bottom() < px(12.), "{send:?} {four:?}");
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
}
