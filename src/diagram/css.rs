//! Works out the CSS in Pele's drawings, which GPUI's SVG renderer doesn't
//! know: variables, `color-mix()`, `min()`, and corners rounded by a style.

use std::{borrow::Cow, collections::HashMap};

type Vars = HashMap<String, String>;

/// How far variables may refer to each other. Pele's go three deep.
const DEEPEST: u8 = 8;

/// `svg` with everything worked out. `theme` has the variables set from
/// outside, such as `--pele-fg`. Only tags are touched: Pele escapes what the
/// labels say, so a `<` always starts one, and a `>` ends it.
pub fn resolve(svg: &str, theme: &[(&str, String)]) -> String {
    let mut vars: Vars = theme
        .iter()
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect();
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some((text, after)) = rest.split_once('<') {
        out.push_str(text);
        out.push('<');
        let (tag, after) = after.split_once('>').unwrap_or((after, ""));
        let tag = if tag.starts_with("svg ") {
            Cow::Owned(declare(tag, &mut vars))
        } else {
            Cow::Borrowed(tag)
        };
        out.push_str(&round(&evaluate(&tag, &vars, 0)));
        out.push('>');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Move the variables that the root's style declares into `vars`. The renderer
/// gives up on a style at the first name that starts with a dash.
fn declare(tag: &str, vars: &mut Vars) -> String {
    let Some((before, style, after)) = style(tag) else {
        return tag.to_string();
    };
    let mut kept = Vec::new();
    for declaration in style.split(';') {
        match declaration.split_once(':') {
            Some((name, value)) if name.trim().starts_with("--") => {
                vars.insert(name.trim().to_string(), value.trim().to_string());
            }
            _ => kept.push(declaration),
        }
    }
    format!("{before}style=\"{}\"{after}", kept.join(";"))
}

/// A tag's text before its style, the style, and the text after it.
fn style(tag: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = tag.split_once("style=\"")?;
    let (style, after) = rest.split_once('"')?;
    Some((before, style, after))
}

/// Corners are only rounded by an attribute.
fn round(tag: &str) -> Cow<'_, str> {
    let radius = style(tag).and_then(|(before, style, after)| {
        let (radius, rest) = style
            .strip_prefix("rx:")
            .map(|style| style.split_once(';').unwrap_or((style, "")))?;
        let radius = radius.trim_end_matches("px");
        Some(format!("{before}rx=\"{radius}\" style=\"{rest}\"{after}"))
    });
    radius.map_or(Cow::Borrowed(tag), Cow::Owned)
}

/// Replace the calls in `css` with their values.
fn evaluate(css: &str, vars: &Vars, depth: u8) -> String {
    const CALLS: [&str; 3] = ["var(", "color-mix(", "min("];
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some((at, call)) = CALLS
        .iter()
        .filter_map(|call| Some((rest.find(call)?, *call)))
        .min()
    {
        out.push_str(&rest[..at]);
        let (inside, after) = arguments(&rest[at + call.len()..]);
        rest = after;
        if depth >= DEEPEST {
            continue;
        }
        let value = |css: &str| evaluate(css.trim(), vars, depth + 1);
        match call {
            "var(" => {
                // All after the first comma is the fallback, more commas too.
                let (name, fallback) = inside.split_once(',').unwrap_or((inside, ""));
                let found = vars.get(name.trim()).map_or(fallback, String::as_str);
                out.push_str(&value(found));
            }
            "min(" => {
                let smallest = value(inside)
                    .split(',')
                    .filter_map(|length| length.trim().trim_end_matches("px").parse().ok())
                    .reduce(f32::min);
                out.push_str(&format!("{}px", smallest.unwrap_or_default()));
            }
            _ => out.push_str(&mix(&value(inside)).unwrap_or_else(|| "none".into())),
        }
    }
    out.push_str(rest);
    out
}

/// Split what follows an opening parenthesis at the one that closes it.
fn arguments(css: &str) -> (&str, &str) {
    let mut open = 1;
    for (at, c) in css.char_indices() {
        match c {
            '(' => open += 1,
            ')' => open -= 1,
            _ => {}
        }
        if open == 0 {
            return (&css[..at], &css[at + 1..]);
        }
    }
    (css, "")
}

/// The color of `in srgb, #rrggbb 75%, #rrggbb`.
fn mix(arguments: &str) -> Option<String> {
    let mut parts = arguments.split(',').skip(1).map(str::trim);
    let (first, share) = parts.next()?.rsplit_once(' ')?;
    let share = share.strip_suffix('%')?.parse::<f32>().ok()? / 100.;
    let (first, second) = (channels(first)?, channels(parts.next()?)?);
    let mixed = std::array::from_fn::<_, 3, _>(|ix| {
        (first[ix] as f32 * share + second[ix] as f32 * (1. - share)).round() as u8
    });
    let [red, green, blue] = mixed;
    Some(format!("#{red:02x}{green:02x}{blue:02x}"))
}

fn channels(color: &str) -> Option<[u8; 3]> {
    let hex = u32::from_str_radix(color.trim().strip_prefix('#')?.get(..6)?, 16).ok()?;
    let [_, channels @ ..] = hex.to_be_bytes();
    Some(channels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(svg: &str) -> String {
        resolve(
            svg,
            &[
                ("--pele-fg", "#ffffff".into()),
                ("--pele-radius", "8px".into()),
            ],
        )
    }

    #[test]
    fn works_out_variables() {
        assert_eq!(
            resolved(
                r#"<svg style="--_fg:var(--pele-fg,#000);--_b:var(--pele-bg,#111);font:16px a"><path fill="var(--_fg)" stroke="var(--_b)"/></svg>"#
            ),
            r##"<svg style="font:16px a"><path fill="#ffffff" stroke="#111"/></svg>"##
        );
    }

    #[test]
    fn mixes_colors_and_rounds_corners() {
        assert_eq!(
            resolved(r##"<g fill="color-mix(in srgb,var(--pele-fg) 50%,#000000)">"##),
            r##"<g fill="#808080">"##
        );
        assert_eq!(
            resolved(r#"<rect style="rx:min(var(--pele-radius),12px);fill:red"/>"#),
            r#"<rect rx="8" style="fill:red"/>"#
        );
    }

    #[test]
    fn leaves_labels_alone() {
        let label = "<text>min(a, b) var(--pele-fg)</text>";
        assert_eq!(resolved(label), label);
    }

    #[test]
    fn stops_at_variables_that_go_in_circles() {
        let svg = r#"<svg style="--a:var(--b);--b:var(--a)"><g fill="var(--a)"/></svg>"#;
        assert_eq!(resolved(svg), r#"<svg style=""><g fill=""/></svg>"#);
    }
}
