//! Small pieces of the interface, in the style of OpenPixel.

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

pub fn logo(size: f32) -> impl IntoElement {
    pixels(size, BRAND, LOGO)
}

/// A tile that is always the same for a model: its name decides the pattern
/// and the color.
pub fn model_glyph(name: &str, size: f32) -> impl IntoElement {
    let (tint, pattern) = glyph(name);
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

fn glyph(name: &str) -> (u32, [f32; 9]) {
    let mut state = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    let mut next = |choices: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 32) % choices) as usize
    };
    let tint = TINTS[next(TINTS.len() as u64)];
    let pattern = std::array::from_fn(|ix| match ix {
        4 => 1.,
        _ => [0., 0.3, 0.65, 0.85][next(4)],
    });
    (tint, pattern)
}

fn pixels(size: f32, tint: u32, pattern: [f32; 9]) -> impl IntoElement {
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
) -> Button {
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
        .icon(Icon::new(icon).size(px(16.)))
        .label(label)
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

#[cfg(test)]
mod tests {
    use super::glyph;

    #[test]
    fn glyphs_are_steady_and_differ() {
        assert_eq!(glyph("llama3.2"), glyph("llama3.2"));
        assert_ne!(glyph("llama3.2"), glyph("lfm3"));
        assert_eq!(glyph("lfm3").1[4], 1.);
    }
}
