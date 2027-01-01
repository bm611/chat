//! The look of the app: a light and a dark theme, set in Proxima where the
//! computer has it, and else in Google Sans Flex. The colors are those of the icon: graphite, white and the ember of
//! its cursor. The system decides which theme shows.

use std::{borrow::Cow, rc::Rc};

use gpui_kit::{
    App, BoxShadow, Rgba, black,
    component::{ActiveTheme as _, Theme, ThemeConfig},
    px, rgb,
};

/// A background and its border, which have no slot of their own in the theme
/// files, in the light and the dark theme.
pub struct Surface {
    light: (u32, u32),
    dark: (u32, u32),
}

impl Surface {
    fn colors(&self, cx: &App) -> (u32, u32) {
        if cx.theme().is_dark() {
            self.dark
        } else {
            self.light
        }
    }

    pub fn bg(&self, cx: &App) -> Rgba {
        rgb(self.colors(cx).0)
    }

    pub fn border(&self, cx: &App) -> Rgba {
        rgb(self.colors(cx).1)
    }
}

/// What the user wrote.
pub const BUBBLE: Surface = Surface {
    light: (0xecedf1, 0xe0e1e6),
    dark: (0x2a2b31, 0x36373e),
};
/// The prompt, and the cards of web sources.
pub const COMPOSER: Surface = Surface {
    light: (0xffffff, 0xdddee3),
    dark: (0x222327, 0x313238),
};
/// The prompt while it is typed in. Only its border is stronger: the caret is
/// already ember, and an ember border would never be off.
pub const FOCUSED: Surface = Surface {
    light: (0xffffff, 0xb4b6bf),
    dark: (0x222327, 0x4b4d56),
};
pub const ACTIVE_ROW: Surface = Surface {
    light: (0xeff0f3, 0xeff0f3),
    dark: (0x313238, 0x313238),
};
/// A row or a card under the pointer.
pub const HOVERED_ROW: Surface = Surface {
    light: (0xf3f4f6, 0xf3f4f6),
    dark: (0x27282d, 0x27282d),
};
/// A control that is switched on. The border is the color of its text.
pub const SELECTED: Surface = Surface {
    light: (0xfbe3d6, 0x8a3608),
    dark: (0x42281b, 0xffb591),
};

/// What lifts the prompt off the sheet.
pub fn composer_shadow(cx: &App) -> Vec<BoxShadow> {
    let strength = if cx.theme().is_dark() { 3. } else { 1. };
    let shadow = |y: f32, blur: f32, alpha: f32| {
        BoxShadow::new(px(0.), px(y), black().opacity(alpha * strength)).blur_radius(px(blur))
    };
    vec![shadow(1., 2., 0.04), shadow(6., 18., 0.06)]
}

/// For headings, in the one weight it has.
pub const DISPLAY_FONT: &str = "Faculty Glyphic";

/// What the app is set in, the first that is installed. They are sold, so they
/// can't be bundled, but macOS comes with Proxima Nova. Without any, it is the
/// font in the theme files.
const TEXT_FONTS: [&str; 2] = ["Proxima Vara", "Proxima Nova"];

/// The dot beside a chat that isn't busy.
pub const IDLE: u32 = 0x5bb974;

const LIGHT: &str = include_str!("../assets/theme-light.json");
const DARK: &str = include_str!("../assets/theme-dark.json");

/// Load the bundled fonts and themes, and show the one the system asks for.
pub fn init(cx: &mut App) {
    let fonts: [&'static [u8]; 7] = [
        include_bytes!("../assets/fonts/GoogleSansFlex-Regular.ttf"),
        include_bytes!("../assets/fonts/GoogleSansFlex-Italic.ttf"),
        include_bytes!("../assets/fonts/GoogleSansFlex-Medium.ttf"),
        include_bytes!("../assets/fonts/GoogleSansFlex-Bold.ttf"),
        include_bytes!("../assets/fonts/FacultyGlyphic-Regular.ttf"),
        include_bytes!("../assets/fonts/GoogleSansCode-Regular.ttf"),
        include_bytes!("../assets/fonts/GoogleSansCode-Bold.ttf"),
    ];
    if let Err(err) = cx
        .text_system()
        .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())
    {
        // The system font still works, so this isn't worth stopping for.
        eprintln!("could not load the bundled fonts: {err}");
    }

    let text_font = text_font(&cx.text_system().all_font_names());
    let [light, dark] = [LIGHT, DARK].map(|file| {
        let mut theme = parse(file);
        if let Some(font) = text_font {
            theme.font_family = Some(font.into());
        }
        Rc::new(theme)
    });
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    Theme::sync_system_appearance(None, cx);
}

fn text_font(installed: &[String]) -> Option<&'static str> {
    TEXT_FONTS
        .into_iter()
        .find(|font| installed.iter().any(|name| name == font))
}

fn parse(file: &str) -> ThemeConfig {
    serde_json::from_str(file).expect("the bundled themes are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_best_font_there_is() {
        let pick = |names: &[&str]| {
            text_font(
                &names
                    .iter()
                    .map(|name| name.to_string())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(pick(&["Arial", "Proxima Nova"]), Some("Proxima Nova"));
        assert_eq!(
            pick(&["Proxima Nova", "Proxima Vara"]),
            Some("Proxima Vara")
        );
        assert_eq!(pick(&["Arial"]), None);
    }

    /// A color missing from one file would silently fall back to the kit's.
    #[test]
    fn themes_set_the_same_colors() {
        let keys = |file: &str, path: &str| {
            let theme: serde_json::Value = serde_json::from_str(file).unwrap();
            let colors = theme.pointer(path).unwrap().as_object().unwrap();
            colors.keys().cloned().collect::<Vec<_>>()
        };
        for path in ["/colors", "/highlight/syntax"] {
            assert_eq!(keys(LIGHT, path), keys(DARK, path));
        }
        assert!(!parse(LIGHT).mode.is_dark());
        assert!(parse(DARK).mode.is_dark());
    }
}
