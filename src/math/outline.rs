//! Glyphs of the KaTeX faces that GPUI won't load: it refuses any font
//! without an `m`, which rules out big delimiters, blackboard bold and script
//! capitals. Their outlines are painted as SVG, which GPUI tints like text.

use std::{cell::RefCell, collections::HashMap, fmt::Write as _};

use gpui_kit::*;

/// Whether the text system can't draw `face`, such as `Size2-Regular`.
pub fn needed(face: &str) -> bool {
    ["AMS", "Caligraphic", "Script", "Size"]
        .iter()
        .any(|family| face.starts_with(family))
}

/// A glyph's outline in font units, with y pointing down.
#[derive(Default)]
struct Outline {
    path: String,
}

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        let _ = write!(self.path, "M{x} {}", -y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let _ = write!(self.path, "L{x} {}", -y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let _ = write!(self.path, "Q{x1} {} {x} {}", -y1, -y);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let _ = write!(self.path, "C{x1} {} {x2} {} {x} {}", -y1, -y2, -y);
    }

    fn close(&mut self) {
        self.path.push('Z');
    }
}

struct Glyph {
    path: String,
    units_per_em: f32,
    /// Left, top, right and bottom, in font units with y pointing down.
    bounds: [f32; 4],
}

fn read(face: &str, c: char) -> Option<Glyph> {
    let data = super::ttf(face)?;
    let font = ttf_parser::Face::parse(&data, 0).ok()?;
    let mut outline = Outline::default();
    let found = font.outline_glyph(font.glyph_index(c)?, &mut outline)?;
    Some(Glyph {
        path: outline.path,
        units_per_em: f32::from(font.units_per_em()),
        bounds: [
            f32::from(found.x_min),
            -f32::from(found.y_max),
            f32::from(found.x_max),
            -f32::from(found.y_min),
        ],
    })
}

/// Paint `c` of `face` with its baseline starting at `origin`. False when the
/// text system should draw it instead.
pub fn paint(
    face: &str,
    c: char,
    origin: Point<Pixels>,
    size: Pixels,
    color: Hsla,
    window: &mut Window,
    cx: &App,
) -> bool {
    thread_local! {
        static GLYPHS: RefCell<HashMap<(String, char), Option<Glyph>>> = RefCell::default();
    }
    if !needed(face) {
        return false;
    }
    GLYPHS.with_borrow_mut(|glyphs| {
        let glyph = glyphs
            .entry((face.to_string(), c))
            .or_insert_with(|| read(face, c));
        let Some(glyph) = glyph else { return false };

        // The picture is placed on whole device pixels, with the glyph set
        // inside it by the fraction left over, so baselines stay level.
        let scale = window.scale_factor();
        let unit = f32::from(size) * scale / glyph.units_per_em;
        let quarter = |at: Pixels| (f32::from(at) * scale * 4.).round() / 4.;
        let (x, y) = (quarter(origin.x), quarter(origin.y));
        let [left, top, right, bottom] = glyph.bounds;
        let (left, top) = ((x + left * unit).floor(), (y + top * unit).floor());
        let width = (x + right * unit).ceil() - left;
        let height = (y + bottom * unit).ceil() - top;

        let (dx, dy) = (x - left, y - top);
        let name = format!("math/{face}/{}/{unit}/{dx}/{dy}", u32::from(c));
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"><path transform="translate({dx} {dy}) scale({unit})" d="{}"/></svg>"#,
            glyph.path
        );
        let bounds = Bounds::new(
            point(px(left / scale), px(top / scale)),
            gpui_kit::size(px(width / scale), px(height / scale)),
        );
        let _ = window.paint_svg(
            bounds,
            name.into(),
            Some(svg.as_bytes()),
            TransformationMatrix::unit(),
            color,
            cx,
        );
        true
    })
}
