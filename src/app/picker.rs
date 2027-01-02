//! The quick model picker above the prompt: every model in a short list, the
//! ones for chatting apart from the ones for images.

use gpui_kit::component::{
    button::{ButtonCustomVariant, ButtonVariants as _},
    popover::Popover,
    separator::Separator,
};

use super::*;
use crate::widgets::model_glyph;

const PICKER_WIDTH: Pixels = px(310.);
/// Room for the prompt under the list, and for a margin above it.
const PICKER_CLEARANCE: Pixels = px(230.);
/// What the picker has besides the list of models, and a margin.
const PICKER_CHROME: Pixels = px(96.);

impl ChatApp {
    pub(super) fn set_picker_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.picker_open = open;
        if open {
            // Models may have come or gone since the last look.
            self.wants_facts = true;
            self.refresh_models(cx);
        }
        cx.notify();
    }

    pub(super) fn render_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name: SharedString = match (self.image_model(), &self.selected) {
            (Some(model), _) => model.name.clone().into(),
            (None, Some(name)) => display_name(name).into(),
            (None, None) => "Select a model".into(),
        };
        let color = cx.theme().sidebar_foreground;
        // The glyph says whose color the prompt has.
        let glyph = self
            .selected
            .as_deref()
            .map(|model| model_glyph(model, 16.));
        // A fill that is seen over the prompt's colors as much as on white.
        let fill = |strength: f32| cx.theme().foreground.opacity(strength);
        let look = ButtonCustomVariant::new(cx)
            // The kit shows a fifth of this one until it is hovered.
            .color(fill(0.4))
            .foreground(color)
            .hover(fill(0.12))
            .active(fill(0.15));
        // Only what is out of the ordinary gets a mark.
        let dot = |color: Hsla| {
            div()
                .flex_shrink_0()
                .size(px(7.))
                .rounded_full()
                .bg(color)
                .into_any_element()
        };
        let (mark, status_tip) = if self.selected_in_cloud() {
            let icon = Icon::new(LucideIcon::Cloud)
                .size(px(14.))
                .text_color(cx.theme().muted_foreground);
            (Some(icon.into_any_element()), "Runs in the cloud")
        } else {
            match self.models {
                Models::Loading => (
                    Some(dot(cx.theme().muted_foreground)),
                    "Connecting to Ollama",
                ),
                Models::Failed(_) => (Some(dot(cx.theme().danger)), "Ollama isn’t connected"),
                Models::Ready => (None, "Runs in Ollama"),
            }
        };
        let picker_tip: SharedString = format!("{name} · {status_tip}. Choose a model").into();
        let (app, content) = (cx.weak_entity(), cx.weak_entity());
        Popover::new("model-popover")
            .anchor(match self.opens_down {
                true => Anchor::TopRight,
                false => Anchor::BottomRight,
            })
            .arrow(true)
            .open(self.picker_open)
            .track_focus(&self.picker_focus)
            .w(PICKER_WIDTH)
            .p(px(8.))
            .rounded(px(14.))
            .trigger(
                Button::new("model-picker")
                    .custom(look)
                    .h(px(36.))
                    .px(px(10.))
                    .rounded(ButtonRounded::Size(px(10.)))
                    .tooltip(picker_tip)
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .items_center()
                            .text_size(px(13.))
                            .font_medium()
                            .text_color(color)
                            .children(glyph)
                            .children(mark)
                            .child(div().max_w(px(160.)).truncate().child(name))
                            .child(label_icon(LucideIcon::ChevronDown).size(px(14.))),
                    ),
            )
            .on_open_change(move |open, _, cx| {
                app.update(cx, |this, cx| this.set_picker_open(*open, cx))
                    .ok();
            })
            .content(move |_, window, cx| match content.upgrade() {
                Some(app) => app
                    .update(cx, |this, cx| this.render_picker_list(window, cx))
                    .into_any_element(),
                None => div().into_any_element(),
            })
    }

    fn render_picker_list(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let chats: Vec<AnyElement> = self
            .model_list
            .iter()
            .map(|model| {
                let row = PickerRow {
                    key: model.name.clone(),
                    name: display_name(&model.name),
                    detail: self.chat_model_detail(model),
                    selected: self.selected.as_ref() == Some(&model.name),
                    installed: true,
                };
                self.render_picker_row(row, cx)
            })
            .collect();
        let pictures: Vec<AnyElement> = match self.studio {
            Some(_) => images::models()
                .iter()
                .map(|model| {
                    let installed = self.installed.contains(&model);
                    let download = self.download.as_ref().filter(|d| d.model == model);
                    let detail = match download {
                        Some(download) => {
                            let done = download.progress.fraction.unwrap_or_default() * 100.;
                            format!("Downloading · {done:.0}%")
                        }
                        None if installed => model.subtitle.clone(),
                        None => format!("Not downloaded · {}", model.size_label()),
                    };
                    let row = PickerRow {
                        selected: installed && self.image_model() == Some(model),
                        key: model.key(),
                        name: model.name.clone(),
                        detail,
                        installed,
                    };
                    self.render_picker_row(row, cx)
                })
                .collect(),
            None => Vec::new(),
        };
        // There is no room for the steps, which the models page has.
        let note = match &self.models {
            _ if !self.model_list.is_empty() => None,
            Models::Loading => Some("Connecting to Ollama…"),
            Models::Failed(_) => Some("Can’t reach Ollama. Manage models shows how to get it."),
            Models::Ready => Some("None installed yet. Manage models shows how to get one."),
        };
        let muted = cx.theme().muted_foreground;
        let heading = |text: &'static str| {
            div()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(2.))
                .text_size(px(12.))
                .line_height(px(16.))
                .font_medium()
                .text_color(muted)
                .child(text)
        };
        // As tall as the side it opens on allows. In a short window it may
        // cover the prompt instead of becoming too short to use.
        let viewport = window.viewport_size().height;
        let max_height = (self.room_beside_composer(window) - PICKER_CHROME)
            .max((viewport - PICKER_CLEARANCE).min(px(220.)))
            .max(px(120.));
        v_flex()
            .id("picker")
            .test_support()
            .w_full()
            .text_size(px(13.5))
            .line_height(px(19.))
            .track_focus(&self.picker_focus)
            // As in a menu, but the focus must not end up behind the list.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let before = window.focused(cx);
                match event.keystroke.key.as_str() {
                    "down" => window.focus_next(cx),
                    "up" => window.focus_prev(cx),
                    _ => return,
                }
                cx.stop_propagation();
                if !this.picker_focus.contains_focused(window, cx)
                    && let Some(before) = before
                {
                    before.focus(window, cx);
                }
            }))
            .child(
                div().max_h(max_height).child(
                    v_flex()
                        .max_h(max_height)
                        .gap(px(2.))
                        .child(heading("Chat"))
                        .when_some(note, |this, note| {
                            this.child(
                                div()
                                    .px(px(10.))
                                    .pb(px(6.))
                                    .text_size(px(12.5))
                                    .text_color(muted)
                                    .child(note),
                            )
                        })
                        .children(chats)
                        .when(!pictures.is_empty(), |this| {
                            this.child(heading("Images")).children(pictures)
                        })
                        .overflow_y_scrollbar(),
                ),
            )
            .child(div().py(px(6.)).child(Separator::horizontal()))
            .child(
                picker_row("manage-models".into(), cx)
                    .aria_label("Manage models")
                    .child(label_icon(LucideIcon::LayoutGrid).size(px(16.)))
                    .child("Manage models…")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_picker_open(false, cx);
                        this.open_models(false, cx);
                    })),
            )
    }

    fn render_picker_row(&self, row: PickerRow, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let status = if row.selected {
            Some((LucideIcon::Check, cx.theme().primary))
        } else if !row.installed {
            Some((LucideIcon::CircleArrowDown, muted))
        } else {
            None
        };
        let (key, installed) = (row.key.clone(), row.installed);
        picker_row(SharedString::from(format!("pick-{}", row.key)), cx)
            .aria_label(row.name.clone())
            .when(row.selected, |this| this.bg(ACTIVE_ROW.bg(cx)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(10.))
                    .items_center()
                    .when(!installed, |this| this.opacity(0.6))
                    .child(model_glyph(&row.key, 30.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_medium().child(row.name))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(muted)
                                    .child(row.detail),
                            ),
                    ),
            )
            .children(status.map(|(icon, color)| {
                Icon::new(icon)
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(color)
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_picker_open(false, cx);
                if installed {
                    this.use_model(key.clone(), window, cx);
                } else {
                    // Where it can be downloaded.
                    this.open_models(true, cx);
                }
            }))
            .into_any_element()
    }

    fn chat_model_detail(&self, model: &ModelInfo) -> String {
        if let Some(provider) = &model.provider {
            return provider.clone();
        }
        let quantization = model.details.quantization_level.trim().to_uppercase();
        let size = (model.size > 0).then(|| images::bytes_label(model.size));
        let parts = [self.parameters(model), Some(quantization), size];
        let parts: Vec<String> = parts
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
        parts.join(" · ")
    }
}

struct PickerRow {
    key: String,
    name: String,
    detail: String,
    selected: bool,
    installed: bool,
}

fn picker_row(
    id: SharedString,
    cx: &App,
) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
    let hovered = ACTIVE_ROW.bg(cx);
    h_flex()
        .id(id)
        .test_support()
        .tab_index(0)
        .role(gpui_kit::Role::Button)
        .flex_shrink_0()
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .gap(px(10.))
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .hover(move |this| this.bg(hovered))
        .focus_visible(move |this| this.bg(hovered))
}
