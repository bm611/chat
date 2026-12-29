//! Small pieces of the interface, in the style of OpenPixel.

use std::time::Duration;

use gpui_kit::{
    assets::IconName as LucideIcon,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
        button::{Button, ButtonRounded, ButtonVariants as _},
        h_flex, v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::theme::{BRAND, SELECTED};

/// The strength of each pixel in the logo, row by row.
const LOGO: [f32; 9] = [0.25, 0.7, 0., 0.7, 1., 0.65, 0., 0.65, 0.25];

/// Colors that tell models apart.
const TINTS: [u32; 5] = [0x4285f4, 0x5bb974, 0xd96570, 0xe8a33d, 0x9b72cb];

/// How often things that show the app is waiting move. Animating them on every
/// frame redraws the whole window at the full rate of the display, which can
/// keep the main thread so busy that what is waited for doesn't get through.
const TICK: Duration = Duration::from_millis(100);

/// How long a button shows that it copied something.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// Counts while the element using it is on screen.
struct Ticker {
    count: usize,
    _task: Task<()>,
}

impl Ticker {
    /// How many ticks the element with this id has been on screen.
    fn count(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> usize {
        let ticker = window.use_keyed_state(id, cx, |_, cx| Self {
            count: 0,
            _task: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let ticked = this.update(cx, |this: &mut Self, cx| {
                        if !cx.reduce_motion() {
                            this.count += 1;
                            cx.notify();
                        }
                    });
                    if ticked.is_err() {
                        break;
                    }
                }
            }),
        });
        ticker.read(cx).count
    }
}

/// Shows that something is going on, one spoke at a time.
#[derive(IntoElement)]
pub struct Waiting {
    size: Pixels,
}

impl Waiting {
    pub fn new() -> Self {
        Self { size: px(14.) }
    }

    pub fn small(mut self) -> Self {
        self.size = px(12.);
        self
    }
}

impl RenderOnce for Waiting {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The icon has eight spokes.
        let turn = (Ticker::count("waiting", window, cx) % 8) as f32 / 8.;
        div().flex_shrink_0().child(
            Icon::new(LucideIcon::Loader)
                .size(self.size)
                .transform(Transformation::rotate(percentage(turn))),
        )
    }
}

/// Fades an element in and out, while what goes in its place is made.
#[derive(IntoElement)]
pub struct Pulse(pub Div);

impl RenderOnce for Pulse {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Two seconds from one peak to the next.
        let phase = Ticker::count("pulse", window, cx) as f32 / 20. * std::f32::consts::TAU;
        self.0.opacity(0.625 + 0.275 * phase.cos())
    }
}

pub fn logo(size: f32) -> impl IntoElement {
    pixels(size, BRAND, LOGO)
}

/// A stream of numbers that is always the same for a name.
struct Noise(u64);

impl Noise {
    fn new(name: &str) -> Self {
        // OpenPixel goes by the bare id, and its patterns are the same.
        let name = name.strip_prefix("image/").unwrap_or(name);
        Self(name.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        }))
    }

    /// From 0 up to 1.
    fn next(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 40) as f32 / (1 << 24) as f32
    }
}

/// The color a model always has. The image models have OpenPixel's.
pub fn tint(model: &str) -> u32 {
    match model {
        "image/flux2-klein-4b" => TINTS[0],
        "image/z-image-turbo" => TINTS[1],
        _ => TINTS[(Noise::new(model).next() * TINTS.len() as f32) as usize],
    }
}

/// A tile that is always the same for a model.
pub fn model_glyph(model: &str, size: f32) -> impl IntoElement + use<> {
    let mut noise = Noise::new(model);
    let pattern = std::array::from_fn(|ix| match ix {
        4 => 1.,
        _ => [0., 0.3, 0.65, 0.85][(noise.next() * 4.) as usize],
    });
    let tint = tint(model);
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size * 0.28))
        .bg(rgb(tint).opacity(0.18))
        .child(pixels(size * 0.56, tint, pattern))
}

/// The top of a model's card: pixels in a pattern of its own, denser to the
/// right. `radius` is that of the card's upper corners.
pub fn card_banner(model: &str, height: Pixels, radius: Pixels) -> impl IntoElement {
    let color = rgb(tint(model));
    let name = model.to_string();
    div()
        .h(height)
        .w_full()
        .overflow_hidden()
        .rounded_t(radius)
        .bg(color.opacity(0.12))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    for (pixel, strength) in banner_pixels(&name, bounds, radius) {
                        window.paint_quad(
                            fill(pixel, color.opacity(strength)).corner_radii(BANNER_PIXEL * 0.18),
                        );
                    }
                },
            )
            .size_full(),
        )
}

const BANNER_PIXEL: Pixels = px(13.);

/// Where the pixels of a banner go, and how strong each is.
fn banner_pixels(name: &str, area: Bounds<Pixels>, radius: Pixels) -> Vec<(Bounds<Pixels>, f32)> {
    let step = BANNER_PIXEL * 1.22;
    let columns = (area.size.width / step) as usize + 1;
    let rows = (area.size.height / step) as usize;
    let mut noise = Noise::new(name);
    let mut pixels = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let noise = noise.next();
            let weight = column as f32 / (columns - 1).max(1) as f32;
            let strength = noise * (0.25 + weight * 0.75);
            if noise >= 0.35 + weight * 0.4 || strength <= 0.02 {
                continue;
            }
            let origin = area.origin + point(step * column as f32, step * row as f32);
            let pixel = Bounds::new(origin, size(BANNER_PIXEL, BANNER_PIXEL));
            // Clipping doesn't follow round corners, so leave those out.
            let x = (area.left() + radius - pixel.left())
                .max(pixel.right() - (area.right() - radius))
                .max(px(0.));
            let y = (area.top() + radius - pixel.top()).max(px(0.));
            let is_outside = x > px(0.) && y > px(0.) && (x / radius).hypot(y / radius) > 1.;
            if !is_outside {
                pixels.push((pixel, strength));
            }
        }
    }
    pixels
}

/// A small label on a banner.
pub fn pill(
    icon: Option<LucideIcon>,
    label: impl Into<SharedString>,
    tint: u32,
    cx: &App,
) -> impl IntoElement {
    let color: Hsla = rgb(tint).into();
    // The tints are too pale for small text on white.
    let text = if cx.theme().is_dark() {
        color
    } else {
        Hsla {
            l: color.l * 0.62,
            ..color
        }
    };
    h_flex()
        .flex_shrink_0()
        .gap(px(5.))
        .items_center()
        .px(px(9.))
        .py(px(3.))
        .rounded_full()
        .bg(cx.theme().background.opacity(0.85))
        .text_size(px(11.5))
        .line_height(px(16.))
        .font_medium()
        .text_color(text)
        .children(icon.map(|icon| Icon::new(icon).size(px(13.)).text_color(text)))
        .child(label.into())
}

/// The call to action on a model's card, in the model's color.
pub fn tint_button(
    id: impl Into<ElementId>,
    icon: Option<LucideIcon>,
    label: impl Into<SharedString>,
    tint: u32,
) -> Button {
    let text = rgb(0x131314);
    Button::new(id)
        .secondary()
        .flex_shrink_0()
        .h(px(34.))
        .px(px(16.))
        .rounded(ButtonRounded::Size(px(17.)))
        .text_size(px(13.))
        .font_medium()
        .bg(rgb(tint))
        .text_color(text)
        .when_some(icon, |this, icon| {
            this.icon(Icon::new(icon).size(px(15.)).text_color(text))
        })
        .label(label)
}

fn pixels(size: f32, tint: u32, pattern: [f32; 9]) -> impl IntoElement + use<> {
    let gap = size * 0.09;
    let pixel = (size - gap * 2.) / 3.;
    v_flex()
        .flex_shrink_0()
        .gap(px(gap))
        .children(pattern.chunks(3).map(|row| {
            h_flex().gap(px(gap)).children(row.iter().map(|strength| {
                div()
                    .size(px(pixel))
                    .rounded(px(size * 0.035))
                    .bg(rgb(tint).opacity(*strength))
            }))
        }))
}

/// A low-contrast capsule for a control.
pub fn chip(
    id: impl Into<ElementId>,
    icon: LucideIcon,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Button {
    let color: Hsla = if selected {
        SELECTED.border(cx).into()
    } else {
        cx.theme().foreground
    };
    Button::new(id)
        .secondary()
        .flex_shrink_0()
        .h(px(32.))
        .px(px(12.))
        .rounded(ButtonRounded::Size(px(16.)))
        .text_size(px(13.))
        .font_medium()
        .text_color(color)
        .when(selected, |this| this.bg(SELECTED.bg(cx)))
        .icon(Icon::new(icon).size(px(15.)).text_color(color))
        .label(label)
}

/// The main call to action. It is only in color when it can be used.
pub fn main_button(
    id: &'static str,
    icon: LucideIcon,
    label: impl Into<SharedString>,
    enabled: bool,
    cx: &App,
) -> Button {
    let text = if enabled {
        cx.theme().primary_foreground
    } else {
        cx.theme().muted_foreground
    };
    Button::new(id)
        .map(|this| {
            if enabled {
                this.primary()
            } else {
                this.secondary()
            }
        })
        .flex_shrink_0()
        .h(px(38.))
        .px(px(18.))
        .rounded(ButtonRounded::Size(px(19.)))
        .text_size(px(14.))
        .font_medium()
        .text_color(text)
        .icon(Icon::new(icon).size(px(16.)).text_color(text))
        .label(label)
}

/// The one thing to do with a prompt, as an icon in a circle. It is only in
/// color when it can be used.
pub fn round_button(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    enabled: bool,
    cx: &App,
) -> Button {
    let color = if enabled {
        cx.theme().primary_foreground
    } else {
        cx.theme().secondary_foreground
    };
    Button::new(id)
        .map(|this| {
            if enabled {
                this.primary()
            } else {
                this.secondary()
            }
        })
        .flex_shrink_0()
        .size(px(36.))
        .rounded(ButtonRounded::Size(px(18.)))
        .icon(Icon::new(icon).size(px(17.)).text_color(color))
        .accessibility_label(label)
}

/// An icon with nothing around it until it is hovered.
pub fn icon_button(id: impl Into<ElementId>, icon: LucideIcon, cx: &App) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .flex_shrink_0()
        .size(px(30.))
        .rounded(ButtonRounded::Size(px(15.)))
        .icon(
            Icon::new(icon)
                .size(px(16.))
                .text_color(cx.theme().sidebar_foreground),
        )
}

/// Copies some text, and shows for a moment that it did. The kit's `Clipboard`
/// can't be given a color, so it would stand out among a message's actions.
#[derive(IntoElement)]
pub struct CopyButton {
    id: ElementId,
    text: SharedString,
}

impl CopyButton {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
        }
    }
}

impl RenderOnce for CopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Dropping the task, as another copy does, ends its countdown.
        let reset = window.use_keyed_state(self.id.clone(), cx, |_, _| None::<Task<()>>);
        let copied = reset.read(cx).is_some();
        let (icon, tooltip) = if copied {
            (LucideIcon::Check, "Copied")
        } else {
            (LucideIcon::Copy, "Copy")
        };
        let text = self.text;
        Button::new(self.id)
            .ghost()
            .xsmall()
            .icon(
                Icon::new(icon)
                    .size(px(14.))
                    .text_color(cx.theme().muted_foreground),
            )
            .tooltip(tooltip)
            .accessibility_label(tooltip)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                reset.update(cx, |reset, cx| {
                    *reset = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(COPIED_FOR).await;
                        this.update(cx, |reset, cx| {
                            *reset = None;
                            cx.notify();
                        })
                        .ok();
                    }));
                    cx.notify();
                });
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, point, px, size};

    use super::{banner_pixels, tint};

    #[test]
    fn models_look_the_same_every_time() {
        let area = Bounds::new(point(px(5.), px(7.)), size(px(340.), px(96.)));
        let radius = px(22.);
        let pixels = |name| banner_pixels(name, area, radius);
        assert_eq!(pixels("lfm3"), pixels("lfm3"));
        assert_ne!(pixels("lfm3"), pixels("llama3.2"));
        assert_eq!(tint("lfm3"), tint("lfm3"));
        assert_ne!(tint("image/flux2-klein-4b"), tint("image/z-image-turbo"));

        // None is in the very corner, whichever model it is.
        for name in ["a", "b", "c", "d", "e", "f"] {
            for (pixel, strength) in pixels(name) {
                assert!(pixel.origin != area.origin && strength < 1.);
                assert!(pixel.top() >= area.top() && pixel.bottom() <= area.bottom());
            }
        }
    }
}
