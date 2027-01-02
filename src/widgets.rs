//! Small pieces of the interface, made of the icon's cursor and the models'
//! pixels.

use std::{
    f32::consts::TAU,
    sync::LazyLock,
    time::{Duration, Instant},
};

use gpui_kit::{
    assets::IconName as LucideIcon,
    component::{
        ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
        button::{Button, ButtonRounded, ButtonVariants as _},
        h_flex,
        scroll::{ScrollableMask, Scrollbar, ScrollbarMode},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::theme::SELECTED;

/// Colors that tell models apart.
const TINTS: [u32; 5] = [0x4f8fba, 0x3fa886, 0xd9627a, 0xd69a2d, 0x8f7ad1];

/// How often things that turn are drawn again. Animating them on every frame
/// redraws the whole window at the full rate of the display, which can keep
/// the main thread so busy that what is waited for doesn't get through. This
/// is every other frame at 60 Hz, which still looks smooth at this size.
const TURN_STEP: Duration = Duration::from_nanos(1_000_000_000 / 30);

/// A slow fade has less to show between two frames.
const FADE_STEP: Duration = Duration::from_millis(50);

/// With motion reduced, only the time waited changes.
const STILL_STEP: Duration = Duration::from_millis(250);

/// All steps are counted from here, so that things on screen together are
/// drawn in the same frames and don't add up to a higher rate.
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// How long a button shows that it copied something.
const COPIED_FOR: Duration = Duration::from_secs(2);

/// Scrolls to the side what is too wide for a reply. `id` must be unique in it.
pub fn sideways(
    id: impl Into<ElementId>,
    content: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let id = id.into();
    let scroll = window
        .use_keyed_state((id.clone(), "scroll"), cx, |_, _| ScrollHandle::default())
        .read(cx)
        .clone();
    // Clipped rather than scrolling, and moved by a mask: a scrolling element
    // would take the wheel from the conversation around it.
    div()
        .id(id)
        .w_full()
        .min_w_0()
        .relative()
        .py(px(2.))
        .child(
            div()
                .id("scroll")
                .flex()
                .w_full()
                .overflow_x_hidden()
                .track_scroll(&scroll)
                // Room for the scrollbar under what needs one.
                .pt(px(6.))
                .pb(px(14.))
                .child(content),
        )
        .child(ScrollableMask::new(Axis::Horizontal, &scroll).id("mask"))
        .child(
            div()
                .absolute()
                .inset_0()
                // Always, so it shows that there is more to the side.
                .child(Scrollbar::horizontal(&scroll).mode(ScrollbarMode::Always)),
        )
}

/// Draws the element using it again as time goes by, while it is on screen.
///
/// Frames drive this, not a timer. Tasks run from the main queue, which macOS
/// may not get to while each frame waits for the display (see `watch_replies`),
/// so a timer stops just when there is something to wait for. And what is shown
/// follows the time, so late frames don't slow it down.
struct Clock {
    since: Instant,
    /// How often to draw again, if at all.
    every: Option<Duration>,
    /// The last step that was drawn.
    step: u128,
    /// Whether a frame is being waited for.
    ticking: bool,
}

impl Clock {
    /// How long the element with this id has been on screen.
    fn watch(
        id: impl Into<ElementId>,
        every: Option<Duration>,
        window: &mut Window,
        cx: &mut App,
    ) -> Duration {
        let clock = window.use_keyed_state(id, cx, |_, _| Self {
            since: Instant::now(),
            every: None,
            step: 0,
            ticking: false,
        });
        let (since, start) = clock.update(cx, |clock, _| {
            if clock.every != every {
                clock.every = every;
                clock.step = every.map_or(0, step_now);
            }
            let start = every.is_some() && !clock.ticking;
            clock.ticking |= start;
            (clock.since, start)
        });
        if start {
            Self::tick(clock.downgrade(), window);
        }
        since.elapsed()
    }

    /// Look at the time with the next frame, which draws nothing by itself.
    /// This goes on until the element is gone, and its state with it.
    fn tick(clock: WeakEntity<Self>, window: &mut Window) {
        window.on_next_frame(move |window, cx| {
            let goes_on = clock.update(cx, |clock, cx| {
                let Some(every) = clock.every else {
                    clock.ticking = false;
                    return false;
                };
                let step = step_now(every);
                if step != clock.step {
                    clock.step = step;
                    cx.notify();
                }
                true
            });
            if goes_on.unwrap_or(false) {
                Self::tick(clock, window);
            }
        });
    }
}

fn step_now(every: Duration) -> u128 {
    EPOCH.elapsed().as_nanos() / every.as_nanos()
}

/// How far into a cycle of this length, from 0 up to 1.
fn cycle(elapsed: Duration, period: Duration) -> f32 {
    (elapsed.as_nanos() % period.as_nanos()) as f32 / period.as_nanos() as f32
}

/// How long a wave takes to cross a grid of pixels.
const WAVE: Duration = Duration::from_millis(1200);

/// Shows that something is going on, as a wave through a few pixels.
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
        let every = (!cx.reduce_motion()).then_some(TURN_STEP);
        let elapsed = Clock::watch("waiting", every, window, cx);
        let phase = every.map(|_| cycle(elapsed, WAVE));
        let strengths = std::array::from_fn(|ix| match phase {
            Some(phase) => 0.45 + 0.55 * wave(ix, phase),
            None => 0.55 + 0.11 * (ix / 3 + ix % 3) as f32,
        });
        pixel_grid(self.size, cx.theme().primary, strengths)
    }
}

/// How lit the pixel at `ix` of a 3x3 grid is, as a wave goes from its upper
/// left corner to its lower right one, once per cycle.
fn wave(ix: usize, phase: f32) -> f32 {
    let along = (ix / 3 + ix % 3) as f32 / 4.;
    // It starts and ends off the grid, so that the pixels rest between two.
    let center = phase * 2. - 0.5;
    (1. - (along - center).abs() / 0.5).max(0.)
}

/// Nine pixels, each as strong as said.
fn pixel_grid(size: Pixels, color: Hsla, strengths: [f32; 9]) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let gap = size * 0.1;
            let side = (size - gap * 2.) / 3.;
            for (ix, strength) in strengths.into_iter().enumerate() {
                let step = side + gap;
                let origin = bounds.origin + point(step * (ix % 3) as f32, step * (ix / 3) as f32);
                let pixel = Bounds::new(origin, gpui_kit::size(side, side));
                window.paint_quad(fill(pixel, color.opacity(strength)).corner_radii(side * 0.2));
            }
        },
    )
    .flex_shrink_0()
    .size(size)
}

/// For how long the cursor after a greeting blinks, before it stays.
const BLINK_FOR: Duration = Duration::from_millis(3180);
const BLINK_STEP: Duration = Duration::from_millis(530);

fn cursor_shows(elapsed: Duration) -> bool {
    elapsed >= BLINK_FOR || (elapsed.as_millis() / BLINK_STEP.as_millis()).is_multiple_of(2)
}

/// The block cursor of the app's icon. It blinks a few times when it appears,
/// and then stays, as nothing here should move for ever.
#[derive(IntoElement)]
pub struct Cursor {
    height: Pixels,
}

impl Cursor {
    pub fn new(height: Pixels) -> Self {
        Self { height }
    }
}

impl RenderOnce for Cursor {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let since = window.use_keyed_state("cursor-since", cx, |_, _| Instant::now());
        let elapsed = since.read(cx).elapsed();
        let blinks = !cx.reduce_motion() && elapsed < BLINK_FOR;
        Clock::watch("cursor", blinks.then_some(BLINK_STEP / 2), window, cx);
        div()
            .flex_shrink_0()
            .w(self.height * 0.42)
            .h(self.height)
            .rounded(self.height * 0.08)
            .bg(cx.theme().primary)
            .when(blinks && !cursor_shows(elapsed), |this| this.opacity(0.))
    }
}

/// Fades an element in and out, while what goes in its place is made.
#[derive(IntoElement)]
pub struct Pulse(pub Div);

impl RenderOnce for Pulse {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let every = (!cx.reduce_motion()).then_some(FADE_STEP);
        let elapsed = Clock::watch("pulse", every, window, cx);
        // Two seconds from one peak to the next.
        let phase = every.map_or(0., |_| cycle(elapsed, Duration::from_secs(2)));
        self.0.opacity(0.625 + 0.275 * (phase * TAU).cos())
    }
}

/// From when the time waited is shown, so that a long wait doesn't look stuck.
const SHOW_WAITED_AFTER: Duration = Duration::from_secs(10);

/// What is shown in a reply's place until it starts: the model's glyph with a
/// wave going through it, what is being done with a light passing over it, and
/// in the end how long it has taken.
#[derive(IntoElement)]
pub struct Thinking {
    model: SharedString,
    label: SharedString,
}

impl Thinking {
    pub fn new(model: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            model: model.into(),
            label: label.into(),
        }
    }
}

impl RenderOnce for Thinking {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let still = cx.reduce_motion();
        let every = if still { STILL_STEP } else { TURN_STEP };
        let waited = Clock::watch("thinking", Some(every), window, cx);
        let motion = (!still).then_some(waited);
        let muted = cx.theme().muted_foreground;
        let bright = cx.theme().foreground;

        let count = self.label.chars().count();
        let light = motion.map(|elapsed| cycle(elapsed, Duration::from_millis(1800)));
        let highlights = self
            .label
            .char_indices()
            .enumerate()
            .filter_map(|(ix, (start, char))| {
                let strength = glint(ix, count, light?);
                (strength > 0.).then(|| {
                    let color = muted.blend(bright.opacity(strength));
                    (start..start + char.len_utf8(), HighlightStyle::from(color))
                })
            })
            .collect::<Vec<_>>();

        h_flex()
            .gap(px(10.))
            .items_center()
            .text_color(muted)
            .child(thinking_glyph(&self.model, motion))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(StyledText::new(self.label).with_highlights(highlights)),
            )
            .children(waited_label(waited).map(|waited| {
                // Room for the widest, so that it doesn't shift about.
                div()
                    .flex_shrink_0()
                    .min_w(px(48.))
                    .text_size(px(12.5))
                    .child(waited)
            }))
    }
}

/// How lit the character at `ix` is, as the light goes from before the first
/// one to past the last, once per cycle.
fn glint(ix: usize, count: usize, phase: f32) -> f32 {
    const REACH: f32 = 5.;
    let center = phase * (count as f32 + REACH * 2.) - REACH;
    (1. - (ix as f32 - center).abs() / REACH).max(0.)
}

fn waited_label(waited: Duration) -> Option<String> {
    let seconds = waited.as_secs();
    (waited >= SHOW_WAITED_AFTER).then(|| match seconds {
        ..60 => format!("{seconds}s"),
        _ => format!("{}m {:02}s", seconds / 60, seconds % 60),
    })
}

/// A model's glyph with light going through its pixels. With no time to go by,
/// it stands still, with every pixel to be seen.
fn thinking_glyph(model: &str, motion: Option<Duration>) -> impl IntoElement + use<> {
    let pattern = glyph_pattern(model);
    let phase = motion.map(|elapsed| cycle(elapsed, WAVE));
    let strengths = std::array::from_fn(|ix| match phase {
        Some(phase) => 0.42 + 0.2 * pattern[ix] + 0.38 * wave(ix, phase),
        None => 0.5 + 0.5 * pattern[ix],
    });
    pixel_grid(px(19.), rgb(tint(model)).into(), strengths)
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

    /// A stream for one place in a grid, the same whatever else is drawn.
    fn at(seed: u64, column: i32, row: i32) -> Self {
        let mut noise = Self(
            seed ^ (column as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
                ^ (row as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f),
        );
        // The first number of a stream is close to its seed's.
        noise.next();
        noise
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

/// How strong each pixel of a model's 3x3 glyph is.
fn glyph_pattern(model: &str) -> [f32; 9] {
    let mut noise = Noise::new(model);
    std::array::from_fn(|ix| match ix {
        4 => 1.,
        _ => [0., 0.3, 0.65, 0.85][(noise.next() * 4.) as usize],
    })
}

/// A tile that is always the same for a model.
pub fn model_glyph(model: &str, size: f32) -> impl IntoElement + use<> {
    let pattern = glyph_pattern(model);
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

/// The distance from one pixel of the field to the next, and its size.
const FIELD_STEP: f32 = 13.;
const FIELD_PIXEL: f32 = 10.;
/// How many steps the field reaches to the sides of the prompt, over it and
/// under it.
const FIELD_SIDES: i32 = 12;
const FIELD_ABOVE: i32 = 12;
const FIELD_BELOW: i32 = 8;

/// A field of pixels around the prompt of a new chat, in the tint of the model
/// and with its glyph repeated: whole next to the prompt, and coming apart
/// away from it. Nothing is put on `clear`, where there is text to read. It takes
/// no clicks.
pub fn pixel_field(
    model: &str,
    prompt: Bounds<Pixels>,
    clear: Vec<Bounds<Pixels>>,
    strength: f32,
) -> impl IntoElement + use<> {
    let model = model.to_string();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            // Nothing is known of the prompt before it has been drawn once.
            if prompt.size.width <= px(0.) {
                return;
            }
            let color: Hsla = rgb(tint(&model)).into();
            for (pixel, alpha) in field_pixels(&model, bounds, prompt, &clear) {
                window
                    .paint_quad(fill(pixel, color.opacity(alpha * strength)).corner_radii(px(2.)));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Where the pixels of the field go, and how strong each is, from 0 to 1. A
/// pixel goes by its place from the prompt's corner, so that a window of
/// another size shows more or less of the same field.
fn field_pixels(
    model: &str,
    area: Bounds<Pixels>,
    prompt: Bounds<Pixels>,
    clear: &[Bounds<Pixels>],
) -> Vec<(Bounds<Pixels>, f32)> {
    let pattern = glyph_pattern(model);
    let seed = Noise::new(model).0;
    let columns = (f32::from(prompt.size.width) / FIELD_STEP).ceil() as i32;
    let rows = (f32::from(prompt.size.height) / FIELD_STEP).ceil() as i32;
    // Off the edges, which have round corners.
    let edge = point(px(14.), px(14.));
    let area = Bounds::from_corners(area.origin + edge, area.bottom_right() - edge);
    let mut pixels = Vec::new();
    for row in -FIELD_ABOVE..rows + FIELD_BELOW {
        for column in -FIELD_SIDES..columns + FIELD_SIDES {
            let place = point(px(column as f32 * FIELD_STEP), px(row as f32 * FIELD_STEP));
            let pixel = Bounds::new(
                prompt.origin + place,
                size(px(FIELD_PIXEL), px(FIELD_PIXEL)),
            );
            let inside = pixel.left() >= area.left()
                && pixel.right() <= area.right()
                && pixel.top() >= area.top()
                && pixel.bottom() <= area.bottom();
            // Under the prompt none would be seen.
            if !inside || prompt.intersects(&pixel) || clear.iter().any(|c| c.intersects(&pixel)) {
                continue;
            }
            // How far out it is, as part of how far the field reaches.
            let out = |at: i32, cells: i32, before: i32, after: i32| {
                if at < 0 {
                    -at as f32 / before as f32
                } else {
                    (at - cells + 1).max(0) as f32 / after as f32
                }
            };
            let x = out(column, columns, FIELD_SIDES, FIELD_SIDES);
            let y = out(row, rows, FIELD_ABOVE, FIELD_BELOW);
            let near = 1. - x.hypot(y);
            if near <= 0. {
                continue;
            }
            let mut noise = Noise::at(seed, column, row);
            // Some copies of the glyph are stronger than others, or they
            // would line up like a row of icons.
            let copy = Noise::at(!seed, column.div_euclid(4), row.div_euclid(4)).next();
            // The glyph, over and over, with a step between one and the next.
            let (x, y) = (column.rem_euclid(4), row.rem_euclid(4));
            if x == 3 || y == 3 {
                continue;
            }
            let glyph = pattern[(y * 3 + x) as usize];
            let alpha = glyph * near * (0.25 + 0.75 * copy) * (0.7 + 0.3 * noise.next());
            if noise.next() < near * near * (0.6 + 1.4 * copy) && alpha > 0.04 {
                pixels.push((pixel, alpha));
            }
        }
    }
    pixels
}

/// An icon in a line of text. Capitals sit half a point above the middle of their
/// line, so the icon does too. The little more makes it a whole pixel, and not
/// none, on a screen with one pixel per point.
pub fn label_icon(icon: impl Into<Icon>) -> Icon {
    icon.into().relative().top(px(-0.6))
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
        .rounded(px(6.))
        .bg(cx.theme().background.opacity(0.85))
        .text_size(px(11.5))
        .line_height(px(16.))
        .font_medium()
        .text_color(text)
        .children(icon.map(|icon| label_icon(icon).size(px(13.)).text_color(text)))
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
        .rounded(ButtonRounded::Size(px(10.)))
        .text_size(px(13.))
        .font_medium()
        .bg(rgb(tint))
        .text_color(text)
        .when_some(icon, |this, icon| {
            this.icon(label_icon(icon).size(px(15.)).text_color(text))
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
        .rounded(ButtonRounded::Size(px(9.)))
        .text_size(px(13.))
        .font_medium()
        .text_color(color)
        .when(selected, |this| this.bg(SELECTED.bg(cx)))
        .icon(label_icon(icon).size(px(15.)).text_color(color))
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
        .rounded(ButtonRounded::Size(px(10.)))
        .text_size(px(14.))
        .font_medium()
        .text_color(text)
        .icon(label_icon(icon).size(px(16.)).text_color(text))
        .label(label)
}

/// The one thing to do with a prompt, as an icon in a rounded square.
/// It is only in color when it can be used.
pub fn send_button(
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
        .rounded(ButtonRounded::Size(px(10.)))
        .icon(Icon::new(icon).size(px(18.)).text_color(color))
        .accessibility_label(label)
}

pub const PROMPT_RADIUS: Pixels = px(20.);
/// The height of the strips that the prompt's colors change by, top to bottom.
const GLOW_STRIP: f32 = 2.;

/// The border and the background of the prompt, washed with color from the
/// left: the picked model's from the top, and the app's ember from the bottom.
/// A hairline of the same colors runs into `edge`. It takes no clicks.
pub fn prompt_glow(
    tint: Option<Hsla>,
    ember: Hsla,
    edge: Hsla,
    background: Hsla,
    focused: bool,
    dark: bool,
) -> impl IntoElement {
    let (wash, line) = glow_strengths(focused, dark);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            // A short prompt keeps its colors, a wide one stays mostly plain.
            let reach = (260. / f32::from(bounds.size.width).max(1.)).clamp(0.48, 0.7);
            window.paint_quad(fill(bounds, edge).corner_radii(PROMPT_RADIUS));
            let hairline = Glow {
                radius: PROMPT_RADIUS,
                strength: line,
                reach: reach + 0.1,
                falloff: 1.,
            };
            hairline.paint(bounds, tint, ember, window);
            let inner = bounds.dilate(px(-1.));
            window.paint_quad(fill(inner, background).corner_radii(PROMPT_RADIUS - px(1.)));
            let inside = Glow {
                radius: PROMPT_RADIUS - px(1.),
                strength: wash,
                reach,
                falloff: 1.5,
            };
            inside.paint(inner, tint, ember, window);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// How strong the wash and the hairline are, at their strongest.
fn glow_strengths(focused: bool, dark: bool) -> (f32, f32) {
    match (dark, focused) {
        (false, false) => (0.13, 0.55),
        (false, true) => (0.19, 0.9),
        (true, false) => (0.11, 0.5),
        (true, true) => (0.145, 0.8),
    }
}

/// One layer of the prompt's color.
struct Glow {
    radius: Pixels,
    strength: f32,
    /// Where it is gone, as part of the width.
    reach: f32,
    /// How fast a color gives way to the other one down the height.
    falloff: f32,
}

impl Glow {
    /// A gradient has only two colors, so each goes left to right, and the
    /// change from top to bottom is made in strips. Each strip is the whole
    /// box seen through a slot, which keeps the corners round.
    fn paint(&self, bounds: Bounds<Pixels>, tint: Option<Hsla>, ember: Hsla, window: &mut Window) {
        // Strips meet on whole pixels of the screen. One cut through would be
        // painted by both, and show as a line.
        let scale = window.scale_factor();
        let snap = |y: Pixels| (f32::from(y) * scale).round();
        let step = (GLOW_STRIP * scale).round().max(1.);
        let (first, last) = (snap(bounds.top()), snap(bounds.bottom()));
        let count = ((last - first) / step).ceil().max(1.);
        for ix in 0..count as usize {
            let from = first + step * ix as f32;
            let to = (from + step).min(last);
            let strip = Bounds::from_corners(
                point(bounds.left(), px(from / scale)),
                point(bounds.right(), px(to / scale)),
            );
            let down = (ix as f32 + 0.5) / count;
            window.with_content_mask(Some(ContentMask { bounds: strip }), |window| {
                let colors = [tint.map(|color| (color, 1. - down)), Some((ember, down))];
                for (color, weight) in colors.into_iter().flatten() {
                    let alpha = self.strength * weight.powf(self.falloff);
                    let wash = linear_gradient(
                        90.,
                        linear_color_stop(color.opacity(alpha), 0.),
                        linear_color_stop(color.opacity(0.), self.reach),
                    );
                    window.paint_quad(fill(bounds, wash).corner_radii(self.radius));
                }
            });
        }
    }
}

/// An icon with nothing around it until it is hovered.
pub fn icon_button(id: impl Into<ElementId>, icon: LucideIcon, cx: &App) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .flex_shrink_0()
        .size(px(30.))
        .rounded(ButtonRounded::Size(px(8.)))
        .icon(
            Icon::new(icon)
                .size(px(16.))
                .text_color(cx.theme().sidebar_foreground),
        )
}

/// Something to do with a message: quieter than what is in the prompt.
pub fn message_button(id: impl Into<ElementId>, icon: LucideIcon, cx: &App) -> Button {
    icon_button(id, icon, cx).size(px(28.)).icon(
        Icon::new(icon)
            .size(px(15.))
            .text_color(cx.theme().muted_foreground),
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
        message_button(self.id, icon, cx)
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
    use std::{cell::Cell, rc::Rc, thread::sleep, time::Duration};

    use gpui_kit::{
        AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, Window, WindowHandle, div, point, px, size, test::TestWindowExt as _,
    };

    use super::{
        BLINK_FOR, Cursor, Pulse, Thinking, Waiting, banner_pixels, cursor_shows, cycle,
        field_pixels, glint, tint, waited_label, wave,
    };

    /// One thing that shows the app is waiting, and how often it was drawn.
    struct Shown {
        which: Option<usize>,
        drawn: Rc<Cell<usize>>,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.drawn.set(self.drawn.get() + 1);
            div().w(px(80.)).children(self.which.map(|which| {
                match which {
                    0 => Thinking::new("lfm3", "Searching the web for something long…")
                        .into_any_element(),
                    1 => Waiting::new().into_any_element(),
                    2 => Pulse(div().size_4()).into_any_element(),
                    _ => Cursor::new(px(30.)).into_any_element(),
                }
            }))
        }
    }

    fn shown(cx: &mut TestAppContext, which: usize) -> (WindowHandle<Shown>, Rc<Cell<usize>>) {
        cx.update(gpui_kit::component::init);
        let drawn = Rc::new(Cell::new(0));
        let window = cx.add_window({
            let drawn = drawn.clone();
            move |_, _| Shown {
                which: Some(which),
                drawn,
            }
        });
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        (window, drawn)
    }

    /// Let some time pass and deliver a frame, without running any task or
    /// timer, as when the main queue is held up. Says how many were waiting
    /// for that frame.
    fn frame(cx: &mut TestAppContext, window: WindowHandle<Shown>) -> usize {
        sleep(Duration::from_millis(60));
        cx.update_window(window.into(), |_, window, cx| {
            window.simulate_next_frame(cx)
        })
        .unwrap()
    }

    #[gpui_kit::test]
    fn frames_alone_keep_the_waiting_moving(cx: &mut TestAppContext) {
        for which in 0..3 {
            let (window, drawn) = shown(cx, which);
            for _ in 0..3 {
                let before = drawn.get();
                let waiting = frame(cx, window);
                assert!(drawn.get() > before, "element {which}");
                // One chain of frames, however often it is drawn.
                assert_eq!(waiting, 1, "element {which}");
            }
        }
    }

    #[gpui_kit::test]
    fn frames_stop_once_the_waiting_is_over(cx: &mut TestAppContext) {
        let (window, _) = shown(cx, 0);
        let show = |cx: &mut TestAppContext, which| {
            window
                .update(cx, |shown, _, cx| {
                    shown.which = which;
                    cx.notify();
                })
                .unwrap();
        };
        show(cx, None);
        // What was already asked for may take a frame or two to run out.
        frame(cx, window);
        frame(cx, window);
        assert_eq!(frame(cx, window), 0);

        // It starts again when it comes back.
        show(cx, Some(0));
        assert_eq!(frame(cx, window), 1);
    }

    #[gpui_kit::test]
    fn nothing_moves_with_motion_reduced(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        cx.update(|cx| cx.set_reduce_motion(true));
        for which in 1..4 {
            let (window, _) = shown(cx, which);
            assert_eq!(frame(cx, window), 0, "element {which}");
        }
    }

    #[test]
    fn the_light_crosses_the_whole_label() {
        let lit = |phase| (0..9).map(|ix| glint(ix, 9, phase)).collect::<Vec<_>>();
        assert!(lit(0.).iter().all(|strength| *strength == 0.));
        assert!(lit(0.5)[4] > 0.8 && lit(0.5)[5] > 0.8);
        assert!(lit(0.999).iter().all(|strength| *strength < 0.01));
        let period = Duration::from_secs(2);
        assert_eq!(cycle(Duration::from_millis(4500), period), 0.25);
    }

    #[test]
    fn only_a_long_wait_is_timed() {
        let label = |seconds| waited_label(Duration::from_secs(seconds));
        assert_eq!(label(9), None);
        assert_eq!(label(12).as_deref(), Some("12s"));
        assert_eq!(label(65).as_deref(), Some("1m 05s"));
    }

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

    #[test]
    fn the_cursor_blinks_a_few_times_and_stays() {
        let shows = |millis| cursor_shows(Duration::from_millis(millis));
        assert!(shows(0) && !shows(600) && shows(1100) && !shows(1700));
        assert!((0..2000).all(|later| cursor_shows(BLINK_FOR + Duration::from_millis(later))));
    }

    #[test]
    fn the_wave_crosses_the_pixels() {
        // At rest before and after, and on its way from one corner to the other.
        assert!((0..9).all(|ix| wave(ix, 0.) == 0. && wave(ix, 1.) == 0.));
        assert!(wave(0, 0.25) > 0.9 && wave(8, 0.25) == 0.);
        assert!(wave(8, 0.75) > 0.9 && wave(0, 0.75) == 0.);
    }

    #[test]
    fn a_model_has_the_same_field_every_time() {
        let area = Bounds::new(point(px(280.), px(44.)), size(px(900.), px(700.)));
        let prompt = Bounds::new(point(px(390.), px(360.)), size(px(680.), px(62.)));
        let greeting = Bounds::new(point(px(390.), px(290.)), size(px(300.), px(50.)));
        let field = |name| field_pixels(name, area, prompt, &[greeting]);
        assert_eq!(field("lfm3"), field("lfm3"));
        assert_ne!(field("lfm3"), field("llama3.2"));
        for name in ["lfm3", "llama3.2", "qwen3:8b", "demo"] {
            let pixels = field(name);
            assert!(pixels.len() > 50 && pixels.len() < 1500, "{}", pixels.len());
            for (pixel, alpha) in pixels {
                assert!(alpha > 0. && alpha <= 1.);
                assert!(!pixel.intersects(&prompt) && !pixel.intersects(&greeting));
                assert!(pixel.left() >= area.left() && pixel.right() <= area.right());
                assert!(pixel.top() >= area.top() && pixel.bottom() <= area.bottom());
            }
        }
        // A smaller window shows part of the same field, not another one.
        let small = Bounds::new(point(px(340.), px(200.)), size(px(780.), px(320.)));
        let whole = field("lfm3");
        let part = field_pixels("lfm3", small, prompt, &[greeting]);
        assert!(part.iter().all(|pixel| whole.contains(pixel)));
    }
}
