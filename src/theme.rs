//! The look of the app: a light and a dark theme, set in Google Sans
//! Flex. The colors are OpenPixel's. The system decides which one shows.

use std::{borrow::Cow, rc::Rc};

use gpui_kit::{
    App, Rgba,
    component::{ActiveTheme as _, Theme, ThemeConfig},
    rgb,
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
    light: (0xf0f4f9, 0xf0f4f9),
    dark: (0x282a2c, 0x282a2c),
};
pub const COMPOSER: Surface = Surface {
    light: (0xf0f4f9, 0xd7dee7),
    dark: (0x1e1f20, 0x333537),
};
pub const ACTIVE_ROW: Surface = Surface {
    light: (0xe3e8ef, 0xe3e8ef),
    dark: (0x333537, 0x333537),
};
/// A sidebar row under the pointer.
pub const HOVERED_ROW: Surface = Surface {
    light: (0xe9eef5, 0xe9eef5),
    dark: (0x282a2c, 0x282a2c),
};
/// A control that is switched on. The border is the color of its text.
pub const SELECTED: Surface = Surface {
    light: (0xd3e3fd, 0x041e49),
    dark: (0x1f3760, 0xd3e3fd),
};

/// For headings, in the one weight it has.
pub const DISPLAY_FONT: &str = "Faculty Glyphic";

/// The orange of the logo.
pub const BRAND: u32 = 0xd15233;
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

    let [light, dark] = [LIGHT, DARK].map(|file| Rc::new(parse(file)));
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    Theme::sync_system_appearance(None, cx);
}

fn parse(file: &str) -> ThemeConfig {
    serde_json::from_str(file).expect("the bundled themes are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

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
