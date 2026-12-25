//! The look of the app: a light and a dark theme, set in Google Sans. The
//! system decides which one shows.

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

pub const BUBBLE: Surface = Surface {
    light: (0xf2f2f2, 0xe6e6e6),
    dark: (0x2a2a2a, 0x383838),
};
pub const COMPOSER: Surface = Surface {
    light: (0xffffff, 0xdcdcdc),
    dark: (0x2b2b2b, 0x3d3d3d),
};
pub const ACTIVE_ROW: Surface = Surface {
    light: (0xe4e4e4, 0xd8d8d8),
    dark: (0x333333, 0x444444),
};
/// A sidebar row under the pointer, which has no border of its own.
pub const HOVERED_ROW: Surface = Surface {
    light: (0xebebeb, 0xebebeb),
    dark: (0x2b2b2b, 0x2b2b2b),
};

const LIGHT: &str = include_str!("../assets/theme-light.json");
const DARK: &str = include_str!("../assets/theme-dark.json");

/// Load the bundled fonts and themes, and show the one the system asks for.
pub fn init(cx: &mut App) {
    let fonts: [&'static [u8]; 6] = [
        include_bytes!("../assets/fonts/GoogleSans-Regular.ttf"),
        include_bytes!("../assets/fonts/GoogleSans-Italic.ttf"),
        include_bytes!("../assets/fonts/GoogleSans-Medium.ttf"),
        include_bytes!("../assets/fonts/GoogleSans-Bold.ttf"),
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
