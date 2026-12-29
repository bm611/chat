//! The settings page: where models come from, and where things are kept.

use super::*;

const PAGE_WIDTH: Pixels = px(640.);
const CARD_RADIUS: Pixels = px(18.);
const CARD_PADDING: Pixels = px(16.);
const TILE_SIZE: Pixels = px(38.);

/// A provider whose options can be shown under its card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Provider {
    Ollama,
    Cloud,
}

impl ChatApp {
    pub(super) fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Settings {
            self.page = Page::Chat;
            self.input.update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.reset_settings_inputs(window, cx);
            self.open_provider = None;
            self.page = Page::Settings;
        }
        cx.notify();
    }

    /// Show the settings with the options of the cloud provider open.
    pub(super) fn open_cloud_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_settings_inputs(window, cx);
        self.open_provider = Some(Provider::Cloud);
        self.page = Page::Settings;
        cx.notify();
    }

    /// Show what is saved, forgetting what was typed and not saved.
    fn reset_settings_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.saved_host();
        let together = self.store.load_settings().together;
        self.show_provider(&together, window, cx);
        self.settings_host
            .update(cx, |input, cx| input.set_value(host, window, cx));
        self.settings_status = None;
        self.provider_status = None;
    }

    fn show_provider(&self, together: &Together, window: &mut Window, cx: &mut Context<Self>) {
        let url = match together.base_url.trim() {
            "" => providers::TOGETHER_BASE,
            url => url,
        };
        for (input, value) in [
            (&self.provider_key, together.api_key.clone()),
            (&self.provider_url, url.to_string()),
            (&self.provider_models, together.models.join(", ")),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    fn toggle_provider_options(
        &mut self,
        provider: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_open = self.open_provider == Some(provider);
        self.reset_settings_inputs(window, cx);
        self.open_provider = (!is_open).then_some(provider);
        cx.notify();
    }

    pub(super) fn on_host_input(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.settings_status = None;
                cx.notify();
            }
            InputEvent::PressEnter { shift: false, .. } => self.save_settings(window, cx),
            _ => {}
        }
    }

    pub(super) fn on_provider_input(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.provider_status = None;
                cx.notify();
            }
            InputEvent::PressEnter { shift: false, .. } => self.save_providers(window, cx),
            _ => {}
        }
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

    fn save_providers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.provider_key.read(cx).value().trim().to_string();
        let url = self.provider_url.read(cx).value().trim().to_string();
        let base_url = if url.is_empty() {
            providers::TOGETHER_BASE.to_string()
        } else {
            url.trim_end_matches('/').to_string()
        };
        let models = Together::parse_models(&self.provider_models.read(cx).value());
        let mut settings = self.store.load_settings();
        settings.together = Together {
            api_key: key,
            base_url,
            models,
            ..self.together.clone()
        };
        match self.store.save_settings(&settings) {
            Ok(()) => {
                self.show_provider(&settings.together, window, cx);
                self.together = settings.together;
                self.provider_status = Some(SettingsStatus::Saved);
                self.refresh_available();
                // What an earlier key or endpoint was asked no longer matters.
                self.cloud_facts_request = None;
                self.describe_cloud(cx);
            }
            Err(err) => {
                self.provider_status = Some(SettingsStatus::Failed(format!("{err:#}").into()));
            }
        }
        cx.notify();
    }

    /// Offer cloud models or not, leaving what is typed on the page alone.
    fn toggle_cloud(&mut self, cx: &mut Context<Self>) {
        let mut settings = self.store.load_settings();
        settings.together.enabled = !self.together.enabled;
        match self.store.save_settings(&settings) {
            Ok(()) => {
                self.together.enabled = settings.together.enabled;
                self.provider_status = None;
                self.refresh_available();
                self.describe_cloud(cx);
            }
            Err(err) => {
                // The message is shown with the options.
                self.open_provider = Some(Provider::Cloud);
                self.provider_status = Some(SettingsStatus::Failed(format!("{err:#}").into()));
            }
        }
        cx.notify();
    }

    pub(super) fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("settings-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .id("settings-page")
                    .test_support()
                    .w_full()
                    .max_w(PAGE_WIDTH)
                    .mx_auto()
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(32.))
                    .gap(px(28.))
                    .child(
                        div()
                            .font_family(DISPLAY_FONT)
                            .text_size(px(28.))
                            .line_height(px(36.))
                            .child("Settings"),
                    )
                    .child(
                        section("Providers", cx)
                            .child(self.render_ollama_card(cx))
                            .child(self.render_cloud_card(cx)),
                    )
                    .child(section("Storage", cx).child(self.render_storage(cx)))
                    .child(
                        div()
                            .text_center()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(format!("Chat {}", env!("CARGO_PKG_VERSION"))),
                    ),
            )
    }

    fn render_ollama_card(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (color, status) = match &self.models {
            Models::Loading => (theme.muted_foreground, "Connecting…".to_string()),
            Models::Ready => (
                rgb(IDLE).into(),
                format!("Active · {}", count(self.local_models.len())),
            ),
            Models::Failed(_) => (theme.danger, "Not connected".to_string()),
        };
        let is_open = self.open_provider == Some(Provider::Ollama);
        let retry = matches!(self.models, Models::Failed(_)).then(|| {
            chip("retry-ollama", LucideIcon::RotateCw, "Try again", false, cx)
                .on_click(cx.listener(|this, _, _, cx| this.load_models(cx)))
        });
        let head = card_head(LucideIcon::Laptop, "Ollama".into(), color, status, cx)
            .children(retry)
            .child(
                options_button("ollama-options", is_open, cx).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.toggle_provider_options(Provider::Ollama, window, cx)
                    },
                )),
            );
        card(cx)
            .child(head)
            .when(is_open, |this| this.child(self.render_ollama_options(cx)))
    }

    fn render_ollama_options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (color, note): (Hsla, SharedString) = match (&self.settings_status, &self.models) {
            (Some(SettingsStatus::Failed(error)), _) | (_, Models::Failed(error)) => {
                (theme.danger, error.clone())
            }
            (_, Models::Loading) => (theme.muted_foreground, "Connecting…".into()),
            (Some(SettingsStatus::Saved), Models::Ready) => (theme.success, "Saved".into()),
            (None, Models::Ready) => (
                theme.muted_foreground,
                "Runs models on this computer, or on another one in your network.".into(),
            ),
        };
        let save = Button::new("save-settings")
            .primary()
            .label("Save")
            .on_click(cx.listener(|this, _, window, cx| this.save_settings(window, cx)));
        options(cx)
            .child(field(
                "Address",
                None,
                Input::new(&self.settings_host),
                Some("Plain HTTP only, for example 127.0.0.1:11434.".into()),
                cx,
            ))
            .child(options_foot(color, note, save))
    }

    fn render_cloud_card(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let has_key = self.together.key().is_some();
        let enabled = self.together.enabled;
        let (color, status) = match (has_key, enabled) {
            (false, _) => (theme.muted_foreground, "Needs an API key".to_string()),
            (true, false) => (theme.muted_foreground, "Off".to_string()),
            (true, true) => {
                let models = self.together.model_list().len();
                (rgb(IDLE).into(), format!("Active · {}", count(models)))
            }
        };
        let is_open = self.open_provider == Some(Provider::Cloud);
        let name = self.together.name();
        let head = card_head(LucideIcon::Cloud, name.clone().into(), color, status, cx)
            .when(has_key, |this| {
                this.child(
                    // The kit's switch can't be found by tests on its own.
                    div()
                        .id("toggle-cloud")
                        .test_support()
                        .flex_shrink_0()
                        .child(
                            Switch::new("toggle-cloud-switch")
                                .checked(enabled)
                                .accessibility_label(format!("Use {name}"))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_cloud(cx))),
                        ),
                )
            })
            .child(
                options_button("cloud-options", is_open, cx).on_click(cx.listener(
                    |this, _, window, cx| this.toggle_provider_options(Provider::Cloud, window, cx),
                )),
            );
        card(cx)
            .child(head)
            .when(is_open, |this| this.child(self.render_cloud_options(cx)))
    }

    fn render_cloud_options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let name = self.together.name();
        let has_env_key = self.together.env_key.is_some();
        let key_hint = match (has_env_key, self.together.is_together()) {
            _ if !self.together.api_key.trim().is_empty() => {
                "Saved as plain text in the settings file on this computer.".to_string()
            }
            (true, true) => format!(
                "Using {} from your shell. A key entered here is used instead.",
                providers::TOGETHER_ENV
            ),
            (true, false) => format!(
                "{} is only sent to Together AI, so {name} needs its own key.",
                providers::TOGETHER_ENV
            ),
            (false, _) => "Saved as plain text in the settings file on this computer.".to_string(),
        };
        let (color, note): (Hsla, SharedString) = match &self.provider_status {
            Some(SettingsStatus::Failed(error)) => (theme.danger, error.clone()),
            Some(SettingsStatus::Saved) => (theme.success, "Saved".into()),
            None => (
                theme.muted_foreground,
                "Only chats where you pick one of these models are sent, with the text of \
                 attached files and web search results. Images can’t be sent yet."
                    .into(),
            ),
        };
        let get_key = self.together.is_together().then(|| {
            Link::new("together-keys")
                .href(providers::TOGETHER_KEYS)
                .text_size(px(12.5))
                .child("Get a key")
                .into_any_element()
        });
        let save = Button::new("save-providers")
            .primary()
            .label("Save")
            .on_click(cx.listener(|this, _, window, cx| this.save_providers(window, cx)));
        options(cx)
            .child(field(
                "API key",
                get_key,
                Input::new(&self.provider_key),
                Some(key_hint.into()),
                cx,
            ))
            .child(field(
                "Models",
                None,
                Input::new(&self.provider_models),
                Some("Separate several with commas.".into()),
                cx,
            ))
            .child(field(
                "Endpoint",
                None,
                Input::new(&self.provider_url),
                Some("Any service with an OpenAI-compatible API works.".into()),
                cx,
            ))
            .child(options_foot(color, note, save))
    }

    fn render_storage(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let show = |id: &'static str, path: PathBuf| {
            let label = if cfg!(target_os = "macos") {
                "Show in Finder"
            } else {
                "Show folder"
            };
            chip(id, LucideIcon::Folder, label, false, cx)
                .on_click(move |_, _, cx| cx.reveal_path(&path))
        };
        let chats = self.store.dir().to_path_buf();
        let images = match &self.studio {
            Some(studio) => {
                let path = studio.models_dir().to_path_buf();
                let detail = short_path(&path);
                storage_row("Image models", detail, show("show-image-models", path), cx)
            }
            None => storage_row(
                "Image models",
                IMAGES_NEEDED.into(),
                image_setup_button("settings-image-setup", cx),
                cx,
            ),
        };
        card(cx)
            .child(storage_row(
                "Chats and images",
                short_path(&chats),
                show("show-chats", chats),
                cx,
            ))
            .child(line(cx))
            .child(images)
    }
}

fn count(models: usize) -> String {
    match models {
        1 => "1 model".into(),
        n => format!("{n} models"),
    }
}

/// A path as people know it, with `~` for the home folder.
fn short_path(path: &std::path::Path) -> SharedString {
    let home = dirs::home_dir();
    match home.and_then(|home| Some(path.strip_prefix(home).ok()?.to_path_buf())) {
        Some(rest) => format!("~/{}", rest.display()).into(),
        None => path.display().to_string().into(),
    }
}

/// A heading, with the cards that are added to it below.
fn section(title: &'static str, cx: &App) -> Div {
    v_flex().gap(px(8.)).child(
        div()
            .text_size(px(13.))
            .font_medium()
            .text_color(cx.theme().muted_foreground)
            .child(title),
    )
}

fn card(cx: &App) -> Div {
    v_flex()
        .w_full()
        .rounded(CARD_RADIUS)
        .bg(cx.theme().muted)
        .overflow_hidden()
}

fn line(cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .h(px(1.))
        .mx(CARD_PADDING)
        .bg(cx.theme().border.opacity(0.5))
}

/// A provider at a glance. Its controls are added to the right.
fn card_head(icon: LucideIcon, name: SharedString, color: Hsla, status: String, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .p(CARD_PADDING)
        .gap(px(12.))
        .items_center()
        .child(
            h_flex()
                .flex_shrink_0()
                .size(TILE_SIZE)
                .items_center()
                .justify_center()
                .rounded(px(11.))
                .bg(theme.secondary)
                .child(
                    Icon::new(icon)
                        .size(px(18.))
                        .text_color(theme.secondary_foreground),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(14.5))
                        .line_height(px(20.))
                        .font_medium()
                        .child(name),
                )
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(theme.muted_foreground)
                        .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(color))
                        .child(div().min_w_0().truncate().child(status)),
                ),
        )
}

fn options_button(id: &'static str, is_open: bool, cx: &App) -> Button {
    icon_button(id, LucideIcon::Settings, cx)
        .with_size(px(24.))
        .tooltip(if is_open { "Hide options" } else { "Options" })
        .when(is_open, |this| this.bg(cx.theme().secondary))
}

/// The part of a card below its head.
fn options(cx: &App) -> Div {
    v_flex().child(line(cx).mb(px(16.)))
}

fn field(
    label: &'static str,
    aside: Option<AnyElement>,
    input: Input,
    hint: Option<SharedString>,
    cx: &App,
) -> impl IntoElement + use<> {
    v_flex()
        .px(CARD_PADDING)
        .pb(px(16.))
        .gap(px(6.))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .text_size(px(13.))
                .line_height(px(18.))
                .child(div().font_medium().child(label))
                .children(aside),
        )
        .child(input)
        .children(hint.map(|hint| {
            div()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(cx.theme().muted_foreground)
                .child(hint)
        }))
}

fn options_foot(color: Hsla, note: SharedString, save: Button) -> impl IntoElement {
    h_flex()
        .px(CARD_PADDING)
        .pb(CARD_PADDING)
        .gap(px(16.))
        .items_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(color)
                .child(note),
        )
        .child(save.flex_shrink_0())
}

fn storage_row(
    title: &'static str,
    detail: SharedString,
    action: Button,
    cx: &App,
) -> impl IntoElement + use<> {
    h_flex()
        .p(CARD_PADDING)
        .gap(px(16.))
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .font_medium()
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .text_color(cx.theme().muted_foreground)
                        .child(detail),
                ),
        )
        .child(action)
}
