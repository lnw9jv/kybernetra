//! Native GPUI window for Kybernetra. All GPUI types live in this crate.

pub mod logs;
pub mod shell;
pub mod topology;
pub mod yaml;

use std::sync::Arc;

use gpui_kit::{App, KeyBinding, Menu, MenuItem};
use kybernetra_cluster::kube::Io;

gpui_kit::actions!(kybernetra, [Quit]);

/// Call once at startup, before opening any window.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    shell::bind_keys(cx);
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
