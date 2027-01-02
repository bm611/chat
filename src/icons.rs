//! The app's icons: Jelly's where there is one, and Lucide's for the rest.
//!
//! They are swapped by path, so the icons that GPUI Component draws in its own
//! controls change as well. See `assets/jelly`.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString, assets::AllAssets};

#[derive(rust_embed::RustEmbed)]
#[folder = "assets/jelly"]
#[prefix = "icons/"]
#[include = "*.svg"]
struct Jelly;

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Jelly::get(path) {
            Some(icon) => Ok(Some(icon.data)),
            None => AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        // Each of Jelly's has the path of a Lucide icon, so this has them all.
        AllAssets.list(path)
    }
}

#[cfg(test)]
mod tests {
    use super::{AllAssets, AssetSource, Icons, Jelly};
    use gpui_kit::assets::IconName;

    #[test]
    fn replaces_lucide_icons() {
        assert!(Jelly::iter().count() > 0);
        for path in Jelly::iter() {
            let lucide = AllAssets.load(&path);
            assert!(lucide.is_ok(), "{path} doesn't replace anything");
            assert_ne!(Icons.load(&path).unwrap(), lucide.unwrap(), "{path}");
        }
    }

    #[test]
    fn keeps_the_other_lucide_icons() {
        let path = IconName::Anchor.path();
        assert!(Jelly::get(&path).is_none());
        assert!(Icons.load(&path).unwrap().is_some());
    }
}
