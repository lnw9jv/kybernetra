//! The icons of the buttons, from Lucide.

use std::borrow::Cow;

use gpui_kit::assets::{Assets as KitAssets, icon_assets};
use gpui_kit::{AssetSource, Result, SharedString};

icon_assets!(
    Extra,
    [
        ArrowDownToLine,
        ArrowLeftRight,
        ArrowUpDown,
        Box,
        Braces,
        CircleQuestionMark,
        Copy,
        FileDiff,
        ListFilter,
        Lock,
        LockOpen,
        Pencil,
        RotateCcwClock,
        ScrollText,
        X,
    ]
);

/// The icons the kit's own parts use, and those only this app does. One that is
/// in neither is drawn as nothing.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => KitAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut icons = KitAssets.list(path)?;
        icons.extend(Extra.list(path)?);
        Ok(icons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever a view names as `IconName::…` must be there to draw.
    #[test]
    fn every_icon_of_a_button_can_be_drawn() {
        let views = [
            include_str!("logs.rs"),
            include_str!("namespace_menu.rs"),
            include_str!("policy.rs"),
            include_str!("shell.rs"),
            include_str!("table_tools.rs"),
            include_str!("terminal.rs"),
            include_str!("ui.rs"),
            include_str!("yaml.rs"),
        ];
        let mut found = 0;
        for name in views
            .iter()
            .flat_map(|view| view.split("IconName::").skip(1))
        {
            let end = name.find(|c: char| !c.is_ascii_alphanumeric()).unwrap();
            let mut path = String::from("icons/");
            for (at, c) in name[..end].char_indices() {
                if at > 0 && (c.is_ascii_uppercase() || c.is_ascii_digit()) {
                    path.push('-');
                }
                path.push(c.to_ascii_lowercase());
            }
            path += ".svg";
            assert!(matches!(Assets.load(&path), Ok(Some(_))), "{path}");
            found += 1;
        }
        assert!(found > 10, "{found}");
    }
}
