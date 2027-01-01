//! The page of a chat that has no messages yet.

use super::*;
use crate::widgets::{Cursor, pixel_field};

/// The height of the greeting and the space under it.
const GREETING_HEIGHT: Pixels = px(70.);
/// What to say at an hour of the day, from 0 to 23.
fn greeting(hour: i8) -> &'static str {
    match hour {
        5..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    }
}

impl ChatApp {
    /// A new chat: a greeting or what is wrong with Ollama, and the
    /// prompt, together in the middle of the window, with the model's pixels
    /// around the prompt.
    pub(super) fn render_new_chat(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let has_models = self.selected.is_some();
        let (title, detail): (&str, SharedString) = match (&self.models, self.image_model()) {
            (Models::Failed(error), Some(_)) if self.model_list.is_empty() => (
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
            (_, None) if has_models => (greeting(TimeZone::system().to_datetime(Timestamp::now()).hour()), "".into()),
            (Models::Loading, None) => ("Connecting to Ollama…", "".into()),
            (_, None) if !has_models && !self.model_list.is_empty() => (
                "Pick a model",
                "There is no model on this computer to use, but cloud models are in the list below."
                    .into(),
            ),
            (Models::Failed(_), None) => ("Ollama isn’t available", OLLAMA_NEEDED.into()),
            (Models::Ready, None) => ("No models installed", MODEL_NEEDED.into()),
        };
        // Someone here to make images can do without a chat model.
        let help = match &self.models {
            Models::Ready if has_models || !self.model_list.is_empty() => None,
            Models::Failed(_) if self.selected_in_cloud() => None,
            _ => self.render_ollama_help(["get-ollama", "copy-pull", "retry-models"], cx),
        };
        // With an image model or a cloud model picked, the text above has all
        // that is needed; the error only matters when nothing can answer.
        let error = match &self.models {
            Models::Failed(error) if !has_models => Some(error.clone()),
            _ => None,
        };
        // In a window too short for everything, the greeting goes. What is wrong
        // and what to do about it stay.
        let height = window.viewport_size().height;
        let composer = self.composer_bounds.size.height.max(px(92.));
        let below = SHEET_INSET + SHEET_FOOT;
        let room = height - HEADER_HEIGHT - composer - below - px(12.);
        let is_plain = detail.is_empty() && help.is_none() && error.is_none();
        let shows_heading = !is_plain || room >= GREETING_HEIGHT;
        let width = (self.panel_width(window) - px(40.)).min(NEW_CHAT_WIDTH);

        // Smaller where it would otherwise take a second line.
        let (title_size, title_height) = match width >= px(420.) {
            true => (px(38.), px(46.)),
            false => (px(28.), px(36.)),
        };
        // Lined up with the prompt under it.
        let heading = v_flex()
            .min_h_0()
            .overflow_hidden()
            .w_full()
            .items_center()
            .px(px(20.))
            .pb(px(22.))
            .child(
                v_flex().w_full().max_w(width).items_start().child(
                    v_flex()
                        .items_start()
                        .gap(px(8.))
                        .max_w_full()
                        .px(px(2.))
                        .on_prepaint(self.measured(cx, |this, bounds| {
                            let changed = this.greeting_bounds != bounds;
                            this.greeting_bounds = bounds;
                            changed
                        }))
                        .child(
                            h_flex()
                                .id("greeting")
                                .test_support()
                                .max_w_full()
                                .gap(px(10.))
                                .items_center()
                                .font_family(DISPLAY_FONT)
                                .text_size(title_size)
                                .line_height(title_height)
                                .child(div().min_w_0().child(title))
                                .child(Cursor::new(title_size * 0.84)),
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
                        })),
                ),
            );

        // The field is the picked model's, and stays off what is to be read.
        let field = self.selected.clone().map(|model| {
            let mut clear = Vec::new();
            if shows_heading {
                clear.push(self.greeting_bounds.dilate(px(14.)));
            }
            let strength = if cx.theme().is_dark() { 0.62 } else { 0.48 };
            pixel_field(&model, self.composer_bounds, clear, strength)
        });
        v_flex()
            .relative()
            .flex_1()
            .min_h_0()
            .justify_center()
            // Kept off the bottom of the window when there is no room to spare.
            .pb(px(6.))
            .children(field)
            .when(shows_heading, |this| this.child(heading))
            .child(self.render_composer(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::greeting;

    #[test]
    fn greets_by_the_time_of_day() {
        for (hour, shown) in [
            (0, "Good evening"),
            (4, "Good evening"),
            (5, "Good morning"),
            (11, "Good morning"),
            (12, "Good afternoon"),
            (17, "Good afternoon"),
            (18, "Good evening"),
            (23, "Good evening"),
        ] {
            assert_eq!(greeting(hour), shown, "{hour}");
        }
    }
}
