//! The model picker: a sheet with a card for every model, the ones for
//! chatting apart from the ones for images.

use gpui_kit::component::{dialog::Dialog, tooltip::Tooltip};

use super::*;
use crate::widgets::{card_banner, pill, tint, tint_button};

const SHEET_WIDTH: Pixels = px(780.);
const SHEET_HEIGHT: Pixels = px(700.);
/// A narrower window than this has room for one card in a row.
const TWO_COLUMNS: Pixels = px(720.);
const CARD_RADIUS: f32 = 24.;

/// What a card says, whichever kind of model it is for.
struct Card {
    key: String,
    name: SharedString,
    subtitle: String,
    description: String,
    badge: Option<String>,
    installed: bool,
    selected: bool,
    /// An icon, the fact beside it, and what that fact is.
    specs: Vec<(LucideIcon, String, &'static str)>,
    warning: Option<String>,
    error: Option<SharedString>,
}

impl ChatApp {
    /// Show every model in detail, starting from the ones for images or not.
    pub(super) fn open_models(
        &mut self,
        at_images: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if at_images {
            self.models_scroll.scroll_to_top_of_item(1);
        } else {
            self.models_scroll.set_offset(point(px(0.), px(0.)));
        }
        // Models may have come or gone since the last look.
        self.wants_facts = true;
        self.refresh_models(cx);
        let app = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            let input = app.clone();
            let dialog = dialog.on_close(move |_, window, cx| {
                input
                    .update(cx, |this, cx| this.focus_prompt(window, cx))
                    .ok();
            });
            match app.upgrade() {
                Some(app) => app.update(cx, |this, cx| this.render_models(dialog, window, cx)),
                None => dialog,
            }
        });
    }

    /// Ready to type, once whatever is closing has let go of the focus.
    fn focus_prompt(&self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.clone();
        window.defer(cx, move |window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx))
        });
    }

    fn close_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        self.focus_prompt(window, cx);
    }

    /// Use a model from now on, in the open chat too.
    pub(super) fn use_model(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.download_error = None;
        self.selected = Some(key.clone());
        if let Some(id) = self.current.clone()
            && let Some(chat) = self.chat_mut(&id)
        {
            chat.data.model = key;
            self.save(&id, cx);
        }
        self.describe_cloud(cx);
        self.focus_prompt(window, cx);
        cx.notify();
    }

    /// Ask the cloud provider how much its models take in, once one of them is
    /// in use. Until then, it isn't contacted at all.
    pub(super) fn describe_cloud(&mut self, cx: &mut Context<Self>) {
        let missing = self.cloud_facts_request.is_none()
            && self.model_list.iter().any(|model| {
                Some(&model.name) == self.selected.as_ref()
                    && model.provider.is_some()
                    && !self.facts.contains_key(model)
            });
        let Some(client) = self.together.client().filter(|_| missing) else {
            return;
        };
        let models = self.together.model_list();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || tx.send(client.context_lengths()));
        self.cloud_facts_request = Some(cx.spawn(async move |this, cx| {
            let result = rx.await;
            this.update(cx, |this, cx| {
                this.cloud_facts_request = None;
                // Without an answer, the limit is simply not shown.
                let Ok(Ok(lengths)) = result else { return };
                for model in models {
                    if let Some(length) = lengths.get(&model.name) {
                        let facts = ModelFacts {
                            context_length: Some(*length),
                            ..ModelFacts::default()
                        };
                        this.facts.insert(model, facts);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Ask Ollama for what its list of models leaves out. Whatever it doesn't
    /// tell is simply not shown.
    pub(super) fn describe_models(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<ModelInfo> = self
            .model_list
            .iter()
            .filter(|model| model.provider.is_none() && !self.facts.contains_key(model))
            .cloned()
            .collect();
        if missing.is_empty() {
            return;
        }
        let ollama = self.ollama.clone();
        let (tx, mut rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            for model in missing {
                let Ok(facts) = ollama.describe(&model.name) else {
                    continue;
                };
                if tx.unbounded_send((model, facts)).is_err() {
                    break;
                }
            }
        });
        self.facts_request = Some(cx.spawn(async move |this, cx| {
            while let Some((model, facts)) = rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    this.facts.insert(model, facts);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
    }

    fn confirm_remove(
        &mut self,
        model: &'static ImageModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(studio) = &self.studio else { return };
        let shared = if studio.shares_models() {
            " OpenPixel uses the same files, so it is removed there too."
        } else {
            ""
        };
        let detail: SharedString = format!(
            "This frees up {}.{shared} Your images are kept, and you can download the model again.",
            model.size_label()
        )
        .into();
        let app = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let app = app.clone();
            alert
                .title(format!("Remove {}?", model.name))
                .description(detail.clone())
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    app.update(cx, |this, cx| this.remove_model(model, cx)).ok();
                    true
                })
        });
    }

    pub(super) fn remove_model(&mut self, model: &'static ImageModel, cx: &mut Context<Self>) {
        let Some(studio) = self.studio.clone() else {
            return;
        };
        if !self.can_remove() {
            return;
        }
        self.download_error = None;
        let removed = cx
            .background_executor()
            .spawn(async move { studio.remove(model) });
        let task = cx.spawn(async move |this, cx| {
            let result = removed.await;
            this.update(cx, |this, cx| {
                this.download_error = result.err().map(|err| (model, format!("{err:#}").into()));
                this.refresh_available();
                // Last, as it holds this very task.
                this.removing = None;
                cx.notify();
            })
            .ok();
        });
        self.removing = Some((model, task));
        cx.notify();
    }

    /// A picture being made needs its model's files.
    fn can_remove(&self) -> bool {
        self.removing.is_none() && self.chats.iter().all(|chat| chat.drawing.is_none())
    }

    fn render_models(&self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) -> Dialog {
        let app = cx.weak_entity();
        let columns = if window.viewport_size().width < TWO_COLUMNS {
            1
        } else {
            2
        };
        dialog
            .w(SHEET_WIDTH)
            .h(SHEET_HEIGHT)
            .centered()
            .close_button(false)
            .rounded(px(26.))
            .px(px(24.))
            .pt(px(18.))
            .pb(px(16.))
            .title(self.render_models_header(cx))
            .content(move |content, _, cx| {
                let Some(app) = app.upgrade() else {
                    return content;
                };
                let body = app.update(cx, |this, cx| {
                    this.render_models_body(columns, cx).into_any_element()
                });
                content.min_h_0().px_0().child(body)
            })
            .footer(self.render_models_footer(cx))
    }

    fn render_models_body(&self, columns: u16, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .id("models")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.models_scroll)
                    .gap(px(28.))
                    .px(px(24.))
                    .pt(px(8.))
                    .pb(px(12.))
                    .text_size(px(13.))
                    .child(self.render_chat_models(columns, cx))
                    .child(self.render_image_models(columns, cx)),
            )
            .vertical_scrollbar(&self.models_scroll)
    }

    fn render_models_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chat_bytes: u64 = self.model_list.iter().map(|model| model.size).sum();
        let image_bytes: u64 = self.installed.iter().map(|model| model.size_bytes).sum();
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap(px(14.))
            .items_center()
            .font_normal()
            .child(logo(30.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_family(DISPLAY_FONT)
                            .text_size(px(28.))
                            .line_height(px(34.))
                            .child("Models"),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .text_color(muted)
                            .child("Pick one to chat with, or one to create with."),
                    ),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .items_end()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .child(div().font_medium().child(format!(
                        "{} on disk",
                        images::bytes_label(chat_bytes + image_bytes)
                    )))
                    .when_some(images::memory_gb(), |this, memory| {
                        this.child(div().text_color(muted).child(format!("{memory} GB memory")))
                    }),
            )
            .child(
                icon_button("close-models", LucideIcon::X, cx)
                    .tooltip("Close")
                    .on_click(cx.listener(|this, _, window, cx| this.close_models(window, cx))),
            )
    }

    fn render_models_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .gap(px(9.))
            .items_center()
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(LucideIcon::Lock).size(px(14.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child("Chat models run in Ollama. Images are made on this Mac."),
            )
            .when_some(self.studio.as_ref(), |this, studio| {
                let dir = studio.models_dir().to_path_buf();
                this.child(
                    chip(
                        "show-models",
                        LucideIcon::Folder,
                        "Show image models",
                        false,
                        cx,
                    )
                    .on_click(move |_, _, cx| cx.reveal_path(&dir)),
                )
            })
            .child(
                Button::new("models-done")
                    .primary()
                    .h(px(36.))
                    .px(px(18.))
                    .rounded(ButtonRounded::Size(px(18.)))
                    .text_size(px(13.5))
                    .font_medium()
                    .label("Done")
                    .on_click(cx.listener(|this, _, window, cx| this.close_models(window, cx))),
            )
    }

    fn render_chat_models(&self, columns: u16, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = match self.model_list.len() {
            1 => "1 model".to_string(),
            n => format!("{n} models"),
        };
        let cards: Vec<AnyElement> = self
            .model_list
            .iter()
            .map(|model| {
                let card = self.chat_card(model);
                let actions = self.render_use(&card, "Ready to chat", cx);
                render_card(card, actions, cx)
            })
            .collect();
        let note = self.chat_models_note().map(|note| {
            let ids = ["models-get-ollama", "models-copy-pull", "models-retry"];
            let help = self.render_ollama_help(ids, cx);
            render_note(note, help, cx)
        });
        section("Chat models", count, note, cards, columns, cx)
    }

    fn render_image_models(
        &self,
        columns: u16,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let models = images::models();
        let count = format!("{} of {} downloaded", self.installed.len(), models.len());
        if self.studio.is_none() {
            let button = image_setup_button("models-image-setup", cx).into_any_element();
            let note = render_note(IMAGES_NEEDED.into(), Some(button), cx);
            return section(
                "Image models",
                String::new(),
                Some(note),
                vec![],
                columns,
                cx,
            );
        }
        let cards = models
            .iter()
            .map(|model| {
                let card = self.image_card(model);
                let actions = self.render_image_actions(model, &card, cx);
                render_card(card, actions, cx)
            })
            .collect();
        section("Image models", count, None, cards, columns, cx)
    }

    /// Why there are no chat models, if there are none.
    fn chat_models_note(&self) -> Option<SharedString> {
        match &self.models {
            _ if !self.model_list.is_empty() => None,
            Models::Loading => Some("Connecting to Ollama…".into()),
            Models::Failed(_) => Some(OLLAMA_NEEDED.into()),
            Models::Ready => Some(MODEL_NEEDED.into()),
        }
    }

    /// For example `1.7B`, once that is known.
    pub(super) fn parameters(&self, model: &ModelInfo) -> Option<String> {
        let listed = model.details.parameter_size.trim();
        if !listed.is_empty() {
            return Some(listed.to_string());
        }
        let facts = self.facts.get(model)?;
        Some(facts.parameter_size.clone()).filter(|size| !size.is_empty())
    }

    fn chat_card(&self, model: &ModelInfo) -> Card {
        let facts = self.facts.get(model).cloned().unwrap_or_default();
        let thinks = model.can("thinking");
        let searches = model.can_use_tools() && self.exa.is_some();
        let description = match (thinks, searches) {
            (true, true) => "Thinks before it answers and can search the web.",
            (true, false) => "Thinks before it answers.",
            (false, true) => "Answers right away and can search the web.",
            (false, false) => "Answers right away, from what it knows.",
        };
        let mut specs = Vec::new();
        if model.size > 0 {
            let size = images::bytes_label(model.size);
            specs.push((LucideIcon::HardDrive, size, "Size on disk"));
        }
        if let Some(parameters) = self.parameters(model) {
            specs.push((LucideIcon::Cpu, parameters, "Parameters"));
        }
        if let Some(context) = facts.context_label() {
            let context = format!("{context} tokens");
            specs.push((
                LucideIcon::Layers,
                context,
                "How much of a chat it can take in",
            ));
        }
        let quantization = model.details.quantization_level.trim();
        if !quantization.is_empty() {
            let quantization = quantization.to_uppercase();
            specs.push((LucideIcon::Zap, quantization, "Quantization"));
        }
        let name = display_name(&model.name);
        let cloud = model.provider.as_deref();
        let mut subtitle = vec![cloud.unwrap_or("Ollama").to_string()];
        // What it goes by in a terminal, when that isn't its name here.
        let tag = model.name.trim_end_matches(":latest");
        if name != tag {
            subtitle.push(tag.into());
        }
        subtitle.extend(model.added().map(|date| format!("Added {date}")));
        if let Some(provider) = cloud {
            specs.push((LucideIcon::Cloud, provider.to_string(), "Served by"));
        }
        Card {
            key: model.name.clone(),
            name: name.into(),
            subtitle: subtitle.join(" · "),
            description: description.into(),
            badge: match (thinks, cloud) {
                (true, _) => Some("Thinking".into()),
                (false, Some(_)) => Some("Cloud".into()),
                (false, None) => None,
            },
            installed: true,
            selected: self.selected.as_ref() == Some(&model.name),
            specs,
            warning: None,
            error: None,
        }
    }

    fn image_card(&self, model: &'static ImageModel) -> Card {
        let key = model.key();
        let installed = self.installed.contains(&model);
        let needed = model.recommended_memory_gb;
        let warning = images::memory_gb()
            .filter(|memory| *memory < needed)
            .map(|memory| {
                format!(
                    "Needs about {needed} GB of memory. This Mac has {memory} GB, so it may be slow or fail to load."
                )
            });
        Card {
            name: model.name.clone().into(),
            subtitle: format!("{} · {}", model.lab, model.subtitle),
            description: model.description.clone(),
            badge: model.badge.clone(),
            installed,
            selected: installed && self.selected.as_ref() == Some(&key),
            specs: vec![
                (LucideIcon::HardDrive, model.size_label(), "Download size"),
                (
                    LucideIcon::MemoryStick,
                    format!("{needed} GB+"),
                    "Recommended memory",
                ),
                (
                    LucideIcon::Zap,
                    format!("{} steps", model.default_steps),
                    "Steps per image",
                ),
                (LucideIcon::BadgeCheck, model.license.clone(), "License"),
            ],
            warning,
            error: self.error_for(model),
            key,
        }
    }

    /// The button that picks a model, or a word that it is the one in use.
    fn render_use(&self, card: &Card, ready: &'static str, cx: &mut Context<Self>) -> AnyElement {
        if card.selected {
            return h_flex()
                .gap(px(7.))
                .items_center()
                .font_medium()
                .text_size(px(12.5))
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(LucideIcon::CircleCheck).size(px(15.)))
                .child(ready)
                .into_any_element();
        }
        let key = card.key.clone();
        tint_button(
            SharedString::from(format!("use-{key}")),
            None,
            "Use this model",
            tint(&key),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.use_model(key.clone(), window, cx);
            this.close_models(window, cx);
        }))
        .into_any_element()
    }

    fn render_image_actions(
        &self,
        model: &'static ImageModel,
        card: &Card,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        if let Some(download) = self.download.as_ref().filter(|d| d.model == model) {
            let percent = download.progress.fraction.unwrap_or_default() * 100.;
            return v_flex()
                .w_full()
                .gap(px(8.))
                .child(ProgressBar::new("card-progress").value(percent))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .items_center()
                        .text_size(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("{percent:.0}% of {}", model.size_label())),
                        )
                        .child(
                            chip("cancel-card-download", LucideIcon::X, "Cancel", false, cx)
                                .tooltip("What has arrived is kept for the next try")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.download = None;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element();
        }
        if self.removing.as_ref().is_some_and(|(m, _)| *m == model) {
            return h_flex()
                .gap(px(8.))
                .items_center()
                .text_color(muted)
                .child(Waiting::new())
                .child("Removing…")
                .into_any_element();
        }
        let link = format!("https://huggingface.co/{}", model.repo);
        let row = h_flex()
            .w_full()
            .gap(px(4.))
            .items_center()
            .justify_between();
        if card.installed {
            let can_remove = self.can_remove();
            return row
                .child(self.render_use(card, "Ready to create", cx))
                .child(
                    h_flex()
                        .gap(px(4.))
                        .child(
                            icon_button(
                                SharedString::from(format!("card-{}", card.key)),
                                LucideIcon::ExternalLink,
                                cx,
                            )
                            .tooltip("Open the model card on Hugging Face")
                            .on_click(move |_, _, cx| cx.open_url(&link)),
                        )
                        .child(
                            icon_button(
                                SharedString::from(format!("remove-{}", card.key)),
                                LucideIcon::Trash,
                                cx,
                            )
                            .disabled(!can_remove)
                            .tooltip("Remove from this Mac")
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.confirm_remove(model, window, cx),
                            )),
                        ),
                )
                .into_any_element();
        }
        let is_partial = self.studio.as_ref().is_some_and(|s| s.has_some_of(model));
        let label = if is_partial {
            "Resume download".to_string()
        } else {
            format!("Download · {}", model.size_label())
        };
        let is_free = self.download.is_none() && self.removing.is_none();
        row.child(
            tint_button(
                SharedString::from(format!("get-{}", card.key)),
                Some(LucideIcon::ArrowDown),
                label,
                tint(&card.key),
            )
            .disabled(!is_free)
            .on_click(cx.listener(move |this, _, _, cx| this.start_download(model, cx))),
        )
        .child(
            Link::new(SharedString::from(format!("card-{}", card.key)))
                .href(link)
                .text_size(px(12.))
                .text_color(muted)
                .child(
                    h_flex()
                        .gap(px(3.))
                        .items_center()
                        .child("Model card")
                        .child(Icon::new(LucideIcon::ArrowUpRight).size(px(12.))),
                ),
        )
        .into_any_element()
    }

    /// Why the last download or removal of this model failed.
    fn error_for(&self, model: &'static ImageModel) -> Option<SharedString> {
        let (failed, error) = self.download_error.as_ref()?;
        (*failed == model).then(|| error.clone())
    }
}

/// Why a section has no cards, and what to do about it.
fn render_note(text: SharedString, action: Option<AnyElement>, cx: &App) -> AnyElement {
    v_flex()
        .items_start()
        .gap(px(10.))
        .p(px(16.))
        .rounded(px(16.))
        .bg(cx.theme().muted)
        .line_height(px(19.))
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .children(action)
        .into_any_element()
}

fn section(
    title: &'static str,
    count: String,
    note: Option<AnyElement>,
    cards: Vec<AnyElement>,
    columns: u16,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .flex_shrink_0()
        .gap(px(12.))
        .child(
            h_flex()
                .gap(px(8.))
                .items_baseline()
                .child(
                    div()
                        .font_family(DISPLAY_FONT)
                        .text_size(px(20.))
                        .line_height(px(26.))
                        .child(title),
                )
                .child(div().text_size(px(12.)).text_color(muted).child(count)),
        )
        .children(note)
        .when(!cards.is_empty(), |this| {
            this.child(div().grid().grid_cols(columns).gap(px(16.)).children(cards))
        })
        .into_any_element()
}

fn render_card(card: Card, actions: AnyElement, cx: &App) -> AnyElement {
    let color = tint(&card.key);
    let muted = cx.theme().muted_foreground;
    let status = if card.selected {
        Some((LucideIcon::CircleCheck, "In use"))
    } else {
        None
    };
    let notice = |icon, color: Hsla, text: SharedString| {
        h_flex()
            .gap(px(8.))
            .items_start()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(color)
            .child(
                Icon::new(icon)
                    .size(px(14.))
                    .mt(px(1.))
                    .flex_shrink_0()
                    .text_color(color),
            )
            .child(div().flex_1().min_w_0().child(text))
    };
    let specs = card.specs.into_iter().map(|(icon, value, meaning)| {
        v_flex()
            .id(meaning)
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(3.))
            .tooltip(move |window, cx| Tooltip::new(meaning).build(window, cx))
            .child(Icon::new(icon).size(px(13.)).text_color(muted))
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(11.5))
                    .line_height(px(15.))
                    .font_medium()
                    .child(value),
            )
    });
    v_flex()
        .id(SharedString::from(format!("model-{}", card.key)))
        .test_support()
        .min_w_0()
        .rounded(px(CARD_RADIUS))
        .border(px(1.5))
        .border_color(if card.selected {
            rgb(color).opacity(0.7).into()
        } else {
            cx.theme().border.opacity(0.6)
        })
        .bg(cx.theme().muted)
        .hover(|this| this.shadow_md())
        .child(
            div()
                .relative()
                .child(card_banner(&card.key, px(96.), px(CARD_RADIUS - 1.5)))
                .child(
                    h_flex()
                        .absolute()
                        .top(px(12.))
                        .left(px(12.))
                        .right(px(12.))
                        .justify_between()
                        .child(match card.badge {
                            Some(badge) => pill(None, badge, color, cx).into_any_element(),
                            None => div().into_any_element(),
                        })
                        .when_some(status, |this, (icon, label)| {
                            this.child(pill(Some(icon), label, color, cx))
                        }),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .gap(px(12.))
                .p(px(16.))
                .child(
                    v_flex()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .font_family(DISPLAY_FONT)
                                .text_size(px(20.))
                                .line_height(px(30.))
                                .child(card.name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(muted)
                                .child(card.subtitle),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(17.))
                        .text_color(muted)
                        .child(card.description),
                )
                .child(
                    h_flex()
                        .py(px(8.))
                        .px(px(4.))
                        .rounded(px(10.))
                        .bg(cx.theme().secondary)
                        .children(specs),
                )
                .when_some(card.warning, |this, text| {
                    this.child(notice(
                        LucideIcon::TriangleAlert,
                        cx.theme().warning,
                        text.into(),
                    ))
                })
                .when_some(card.error, |this, text| {
                    this.child(notice(LucideIcon::CircleAlert, cx.theme().danger, text))
                })
                .child(div().flex_1())
                .child(h_flex().min_h(px(34.)).items_center().child(actions)),
        )
        .into_any_element()
}
