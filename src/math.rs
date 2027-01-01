//! LaTeX in replies, typeset with the KaTeX fonts.
//!
//! RaTeX parses and lays a formula out into glyphs, rules and paths, in ems.
//! Those are drawn with GPUI's own text and path painting, so they are as sharp
//! as the words around them at any scale, and take their color.

use std::{
    borrow::Cow,
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, LazyLock, Mutex},
};

use gpui_kit::{
    component::{
        ActiveTheme as _,
        scroll::{ScrollableMask, Scrollbar, ScrollbarMode},
        text::{
            InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownPlugin,
            markdown_ast::Node,
        },
    },
    *,
};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_types::{
    color::Color, display_item::DisplayItem, display_item::DisplayList, math_style::MathStyle,
    path_command::PathCommand,
};

mod outline;
mod rewrite;

pub use rewrite::rewrite;
use rewrite::{DISPLAY, MARK, restore};

/// The KaTeX fonts are small for their size beside the app's own.
const INLINE_SCALE: f32 = 1.15;
const DISPLAY_SCALE: f32 = 1.21;
/// Formulas kept laid out. More than a long conversation shows.
const CACHE: usize = 1024;
/// Longer than any formula a person would read.
const LONGEST: usize = 8000;
/// Marks what should take the color of the text around it, which `\color`
/// overrides.
const TEXT_COLOR: Color = Color::new(0.001, 0.002, 0.003, 1.);

/// A formula as read from the reply.
struct Math {
    latex: SharedString,
    /// `None` when it couldn't be typeset.
    formula: Option<Arc<DisplayList>>,
}

/// Lay a formula out, or find it already done.
fn typeset(latex: &str, display: bool) -> Option<Arc<DisplayList>> {
    type Cache = HashMap<(String, bool), Option<Arc<DisplayList>>>;
    static DONE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

    let key = (latex.to_string(), display);
    let cached = DONE.lock().ok().and_then(|done| done.get(&key).cloned());
    if let Some(formula) = cached {
        return formula;
    }
    let formula = (latex.len() <= LONGEST)
        .then(|| {
            // A bug in the typesetter must not take the app down with it.
            catch_unwind(AssertUnwindSafe(|| lay_out(latex, display)))
                .ok()
                .flatten()
        })
        .flatten()
        .map(Arc::new);
    if let Ok(mut done) = DONE.lock() {
        if done.len() >= CACHE {
            done.clear();
        }
        done.insert(key, formula.clone());
    }
    formula
}

fn lay_out(latex: &str, display: bool) -> Option<DisplayList> {
    // Equation numbers mean nothing in a chat, and look like part of the sum.
    let latex =
        ["align", "equation", "gather", "alignat"]
            .iter()
            .fold(latex.to_string(), |latex, name| {
                latex
                    .replace(
                        &format!("\\begin{{{name}}}"),
                        &format!("\\begin{{{name}*}}"),
                    )
                    .replace(&format!("\\end{{{name}}}"), &format!("\\end{{{name}*}}"))
            });
    let nodes = ratex_parser::parse(&latex).ok()?;
    let options = LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: TEXT_COLOR,
        ..Default::default()
    };
    let laid_out = layout(&nodes, &options);
    validate_layout(&laid_out).ok()?;
    let list = to_display_list(&laid_out);
    let sane = |length: f64| length.is_finite() && (0. ..2000.).contains(&length);
    (sane(list.width) && sane(list.height) && sane(list.depth) && !list.items.is_empty())
        .then_some(list)
}

/// Read formulas in `extensions`' Markdown, and draw them.
pub fn extend(extensions: MarkdownExtensions) -> MarkdownExtensions {
    extensions.plugin(Inline).plugin(Display)
}

/// A node that selects, copies and is read out as its source.
fn node(name: &'static str, latex: String, display: bool) -> MarkdownNode {
    let delimiter = if display { "$$" } else { "$" };
    let source = format!("{delimiter}{latex}{delimiter}");
    let math = Math {
        formula: typeset(&latex, display),
        latex: latex.into(),
    };
    let label = format!("Math: {}", math.latex);
    MarkdownNode::new(name, math)
        .text(source.clone())
        .markdown(source)
        .accessibility_label(label)
}

/// A formula within a line of text.
struct Inline;

impl MarkdownPlugin for Inline {
    fn name(&self) -> &str {
        "chat-math-inline"
    }

    fn parse(
        &self,
        found: &Node,
        _: &gpui_kit::component::text::MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let Node::InlineMath(math) = found else {
            return None;
        };
        // Only what `rewrite` wrote: any other dollar signs are prose.
        let inner = math.value.strip_prefix(MARK)?;
        let display = inner.starts_with(DISPLAY);
        let latex = restore(inner.trim_start_matches(DISPLAY));
        Some(node("chat-math-inline", latex, display))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let math = node.data::<Math>()?;
        let Some(formula) = math.formula.clone() else {
            let source = div()
                .font_family(cx.theme().mono_font_family.clone())
                .child(node.as_text().to_string());
            return Some(InlineElement::new(source));
        };
        load_fonts(cx);
        let mut size = f32::from(context.font_size()) * INLINE_SCALE;
        // A line can't scroll, so a very long formula shrinks to fit one.
        let room = (f32::from(window.viewport_size().width) - 360.).max(260.);
        size *= (room / (formula.width as f32 * size)).clamp(0.5, 1.);
        let baseline = px((formula.height as f32 * size).ceil());
        let color = context.text_style().color;
        let element = div()
            .id("math")
            .test_support()
            .role(Role::Image)
            .aria_label(node.accessibility_name().to_string())
            .child(draw(formula, size, Some(color)));
        Some(InlineElement::new(element).with_baseline(baseline))
    }
}

/// A formula on lines of its own.
struct Display;

impl MarkdownPlugin for Display {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "chat-math"
    }

    fn parse(
        &self,
        found: &Node,
        _: &gpui_kit::component::text::MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let Node::Math(math) = found else { return None };
        Some(node("chat-math", math.value.trim().to_string(), true))
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(math) = node.data::<Math>() else {
            return Empty.into_any_element();
        };
        let Some(formula) = math.formula.clone() else {
            return div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(cx.theme().muted)
                .font_family(cx.theme().mono_font_family.clone())
                .child(math.latex.clone())
                .into_any_element();
        };
        load_fonts(cx);
        let rem = window.rem_size();
        let size = f32::from(window.text_style().font_size.to_pixels(rem)) * DISPLAY_SCALE;
        // Blocks in one reply are told apart by where they start.
        let start = node.source_range().map_or(0, |range| range.start);
        let scroll = window
            .use_keyed_state(("math-scroll", start), cx, |_, _| ScrollHandle::default())
            .read(cx)
            .clone();
        // Clipped rather than scrolling, and moved by a mask: a scrolling
        // element would take the wheel from the conversation around it.
        div()
            .id(("math", start))
            .test_support()
            .role(Role::Image)
            .aria_label(node.accessibility_name().to_string())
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
                    // Room for the scrollbar under a formula that needs one.
                    .pt(px(6.))
                    .pb(px(14.))
                    .child(div().flex_none().mx_auto().child(draw(formula, size, None))),
            )
            .child(ScrollableMask::new(Axis::Horizontal, &scroll).id("mask"))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    // Always, so it shows that there is more to the side.
                    .child(Scrollbar::horizontal(&scroll).mode(ScrollbarMode::Always)),
            )
            .into_any_element()
    }
}

/// Register the KaTeX fonts, the first time a formula is drawn.
fn load_fonts(cx: &mut App) {
    struct Loaded;
    impl Global for Loaded {}
    if cx.has_global::<Loaded>() {
        return;
    }
    cx.set_global(Loaded);
    let fonts = FACES
        .iter()
        .filter(|name| !outline::needed(name))
        .filter_map(|name| ttf(name))
        .collect::<Vec<_>>();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("could not load the math fonts: {err}");
    }
}

const FACES: [&str; 20] = [
    "AMS-Regular",
    "Caligraphic-Bold",
    "Caligraphic-Regular",
    "Fraktur-Bold",
    "Fraktur-Regular",
    "Main-Bold",
    "Main-BoldItalic",
    "Main-Italic",
    "Main-Regular",
    "Math-BoldItalic",
    "Math-Italic",
    "SansSerif-Bold",
    "SansSerif-Italic",
    "SansSerif-Regular",
    "Script-Regular",
    "Size1-Regular",
    "Size2-Regular",
    "Size3-Regular",
    "Size4-Regular",
    "Typewriter-Regular",
];

/// The font file of a face, such as `Main-Regular`.
fn ttf(face: &str) -> Option<Cow<'static, [u8]>> {
    ratex_katex_fonts::ttf_bytes(&format!("KaTeX_{face}.ttf"))
}

/// The KaTeX face a display item names, such as `Main-BoldItalic`. Characters
/// outside those fonts, as in `\text{}`, fall back to the system's.
fn face(name: &str) -> Font {
    let (family, style) = name.split_once('-').unwrap_or((name, "Regular"));
    let mut face = if family.starts_with("CJK") || family.starts_with("Emoji") {
        font(".SystemUIFont")
    } else {
        font(format!("KaTeX_{family}"))
    };
    if style.starts_with("Bold") {
        face.weight = FontWeight::BOLD;
    }
    if style.ends_with("Italic") {
        face.style = FontStyle::Italic;
    }
    face
}

/// An element the size of the formula at `size` pixels to the em. Without a
/// `color`, it takes that of the text around it.
fn draw(formula: Arc<DisplayList>, size: f32, color: Option<Hsla>) -> impl IntoElement {
    let width = px((formula.width as f32 * size).ceil());
    let height = px(((formula.height + formula.depth) as f32 * size).ceil());
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let text = color.unwrap_or_else(|| window.text_style().color);
            for item in &formula.items {
                paint(item, bounds.origin, size, text, window, cx);
            }
        },
    )
    .w(width)
    .h(height)
    .flex_none()
}

fn paint(
    item: &DisplayItem,
    origin: Point<Pixels>,
    size: f32,
    text: Hsla,
    window: &mut Window,
    cx: &App,
) {
    let at = |x: f64, y: f64| origin + point(px(x as f32 * size), px(y as f32 * size));
    let tint = |color: Color| -> Hsla {
        if color == TEXT_COLOR || color == Color::BLACK {
            text
        } else {
            Rgba {
                r: color.r,
                g: color.g,
                b: color.b,
                a: color.a,
            }
            .into()
        }
    };
    match item {
        DisplayItem::GlyphPath {
            x,
            y,
            scale,
            font,
            char_code,
            color,
        } => {
            let Some(c) = char::from_u32(*char_code) else {
                return;
            };
            let size = px(*scale as f32 * size);
            if outline::paint(font, c, at(*x, *y), size, tint(*color), window, cx) {
                return;
            }
            let string = SharedString::from(c.to_string());
            let run = TextRun {
                len: string.len(),
                font: face(font),
                color: text,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(string, size, &[run], None);
            // The glyph is found by shaping, but placed where RaTeX says.
            let Some((font, glyph)) = line
                .runs
                .first()
                .and_then(|run| Some((run.font_id, run.glyphs.first()?)))
            else {
                return;
            };
            let _ = if glyph.is_emoji {
                window.paint_emoji(at(*x, *y), font, glyph.id, size)
            } else {
                window.paint_glyph(at(*x, *y), font, glyph.id, size, tint(*color))
            };
        }
        DisplayItem::Line {
            x,
            y,
            width,
            thickness,
            color,
            dashed,
        } => {
            // A hairline thinner than a pixel would come and go.
            let thickness = px((*thickness as f32 * size).max(1.));
            let from = at(*x, *y) - point(px(0.), thickness / 2.);
            let width = px(*width as f32 * size);
            let dash = if *dashed { thickness * 4. } else { width };
            let mut done = px(0.);
            while done < width && dash > px(0.) {
                let bounds = Bounds::new(
                    from + point(done, px(0.)),
                    gpui_kit::size(dash.min(width - done), thickness),
                );
                window.paint_quad(fill(bounds, tint(*color)));
                done += dash * 2.;
            }
        }
        DisplayItem::Rect {
            x,
            y,
            width,
            height,
            color,
        } => {
            let bounds = Bounds::new(
                at(*x, *y),
                gpui_kit::size(
                    px((*width as f32 * size).max(1.)),
                    px((*height as f32 * size).max(1.)),
                ),
            );
            window.paint_quad(fill(bounds, tint(*color)));
        }
        DisplayItem::Path {
            x,
            y,
            commands,
            fill: filled,
            color,
        } => {
            let to = |dx: f64, dy: f64| at(x + dx, y + dy);
            let color = tint(*color);
            // Each part is filled by itself: arrows are put together from
            // pieces wound opposite ways, which would cancel each other out.
            for part in parts(commands) {
                let mut path = if *filled {
                    PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
                        fill_rule: FillRule::NonZero,
                    }))
                } else {
                    PathBuilder::stroke(px(1.5))
                };
                for command in part {
                    match *command {
                        PathCommand::MoveTo { x, y } => path.move_to(to(x, y)),
                        PathCommand::LineTo { x, y } => path.line_to(to(x, y)),
                        PathCommand::CubicTo {
                            x1,
                            y1,
                            x2,
                            y2,
                            x,
                            y,
                        } => path.cubic_bezier_to(to(x, y), to(x1, y1), to(x2, y2)),
                        PathCommand::QuadTo { x1, y1, x, y } => path.curve_to(to(x, y), to(x1, y1)),
                        PathCommand::Close => path.close(),
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        }
    }
}

/// The stretches of a path that each start with a move.
fn parts(commands: &[PathCommand]) -> impl Iterator<Item = &[PathCommand]> {
    commands.chunk_by(|_, next| !matches!(next, PathCommand::MoveTo { .. }))
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` macro.
    use std::sync::Arc;

    use super::{FACES, LONGEST, node, outline, ttf, typeset};

    #[test]
    fn formulas_are_laid_out() {
        for latex in [
            r"y = x^2",
            r"\dfrac{dy}{dx}",
            r"\begin{aligned} \text{a é} &= \sqrt[3]{\sqrt{b}} \\ &= c . \end{aligned}",
            r"\begin{pmatrix}1&0\\0&1\end{pmatrix}",
            r"f(x)=\begin{cases}x & x>0\\ 0 & \text{otherwise}\end{cases}",
            r"\sum_{i=1}^{n} \boxed{\mathbb{R}} \lim_{h \to 0} \int_0^\infty",
            r"\begin{align} a &= b \end{align}",
        ] {
            let formula = typeset(latex, true).unwrap_or_else(|| panic!("{latex}"));
            assert!(formula.width > 0. && formula.height > 0.);
        }
        let first = typeset("x", false).unwrap();
        assert!(Arc::ptr_eq(&first, &typeset("x", false).unwrap()));
    }

    /// GPUI won't load a font without an `m`, so those are drawn as outlines.
    #[test]
    fn faces_without_an_m_are_drawn_as_outlines() {
        for face in FACES {
            let data = ttf(face).unwrap();
            let font = ttf_parser::Face::parse(&data, 0).unwrap();
            assert_eq!(
                font.glyph_index('m').is_none(),
                outline::needed(face),
                "{face}"
            );
        }
    }

    #[test]
    fn a_formula_selects_and_copies_as_its_source() {
        let node = node("chat-math", r"\frac{1}{2}".into(), true);
        assert_eq!(node.as_text(), r"$$\frac{1}{2}$$");
        assert_eq!(node.as_markdown(), r"$$\frac{1}{2}$$");
        assert_eq!(node.accessibility_name(), r"Math: \frac{1}{2}");
    }

    #[test]
    fn broken_formulas_are_refused() {
        for latex in [r"\frac{", r"\notacommand", r"x^^", r"\begin{aligned}", ""] {
            assert!(typeset(latex, true).is_none(), "{latex}");
        }
        let deep = "{".repeat(3000) + &"}".repeat(3000);
        let _ = typeset(&deep, false);
        assert!(typeset(&"x".repeat(LONGEST + 1), false).is_none());
    }
}
