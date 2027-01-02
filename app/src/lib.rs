//! Native GPUI window for Kybernetra. All GPUI types live in this crate.

#[cfg(feature = "baseline")]
pub mod baseline;
mod chooser;
pub mod chrome;
pub mod context_menu;
mod icons;
pub mod logs;
mod namespace_menu;
mod policy;
pub mod shell;
mod sidebar;
pub mod table;
pub mod table_tools;
pub mod tabs;
pub mod terminal;
pub mod theme;
pub mod topology;
mod ui;
pub mod yaml;

use std::sync::Arc;

pub use icons::Assets;

use gpui_kit::{App, KeyBinding, Menu, MenuItem, Pixels, Size, px};
use kybernetra_cluster::kube::Io;

gpui_kit::actions!(kybernetra, [Quit]);

/// In a smaller window the longest names could push a difference out of sight,
/// where it could be approved unseen.
pub const MIN_WINDOW: Size<Pixels> = Size {
    width: px(800.),
    height: px(600.),
};

/// Call once at startup, before opening any window.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    theme::init(cx);
    shell::bind_keys(cx);
    terminal::bind_keys(cx);
    // macOS gives an app no Quit of its own. Bound first: the menu shows the key.
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus([Menu::new("Kybernetra").items([MenuItem::action("Quit Kybernetra", Quit)])]);
}

/// Stops the cluster runtime when the app quits. `detach` keeps the
/// subscription alive; dropping it would unregister the hook.
pub fn shutdown_on_quit(io: Arc<Io>, cx: &mut App) {
    cx.on_app_quit(move |_| {
        io.shutdown();
        async {}
    })
    .detach();
}
