//! The words and the one action for what a connection may do.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    App, Div, InteractiveElement as _, ParentElement as _, Stateful,
    StatefulInteractiveElement as _, Styled, div, px, rgb,
};
use kybernetra::cluster::{Access, Restriction};
use kybernetra::health::Level;
use kybernetra_cluster::Backend;
use kybernetra_cluster::policy::{Remedy, describe, sentence, short};
use kybernetra_cluster::settings::{DAMAGED_TEXT, NEWER_TEXT, Store, UNREAD_SETTINGS_TEXT};

use crate::theme::palette;
use crate::ui::{button, symbol};

/// What the first press of turning read-only on says.
pub(crate) const TURN_ON_WARNING: &str = "Not turned on yet: this ends every open terminal of \
    this cluster, also in other windows. What runs in them may go on. Press again to turn it on.";

pub(crate) fn level(access: &Access) -> Level {
    match access {
        Access::Writable(_) => Level::Good,
        Access::Checking | Access::ReadOnly(_) => Level::Neutral,
        Access::Restricted(Restriction::Build) => Level::Neutral,
        Access::Restricted(_) => Level::Warning,
    }
}

/// `describe(access).text`, plus where the settings file is when moving it
/// away would help.
pub(crate) fn words(access: &Access, store: &Store) -> String {
    let mut text = describe(access).text;
    if let Access::Restricted(Restriction::Settings(why)) = access
        && [UNREAD_SETTINGS_TEXT, DAMAGED_TEXT, NEWER_TEXT].contains(why)
        && let Some(path) = store.path()
    {
        text.push_str(&format!(
            " The file is {}. Move it away to start all clusters read-only.",
            path.display()
        ));
    }
    text
}

pub(crate) fn action(id: &'static str, access: &Access, cx: &App) -> Option<Stateful<Div>> {
    let remedy = describe(access).remedy?;
    let icon = match remedy {
        Remedy::Retry => IconName::RefreshCw,
        Remedy::ConfirmCluster { .. } | Remedy::ConfirmEndpoint => IconName::Check,
        Remedy::TurnReadOnlyOff { .. } => IconName::LockOpen,
        Remedy::TurnReadOnlyOn | Remedy::SaveReadOnly => IconName::Lock,
    };
    Some(button(id, icon, remedy.label(), Some("\u{2318}L"), cx))
}

/// Sidebar block: symbol, full words, action, and the notice when one is set.
pub(crate) fn block(
    id: &'static str,
    access: &Access,
    store: &Store,
    notice: Option<&str>,
    action: Option<Stateful<Div>>,
    cx: &App,
) -> Div {
    let color = rgb(palette(cx).glass_dim);
    v_flex()
        .gap(px(4.))
        .px(px(12.))
        .py(px(6.))
        .child(
            h_flex()
                .items_start()
                .gap(px(6.))
                .child(symbol(level(access), cx).text_color(color))
                .child(
                    div()
                        .debug_selector(move || format!("{id}-state"))
                        .flex_1()
                        .min_w_0()
                        .text_color(color)
                        .child(words(access, store)),
                ),
        )
        .children(action)
        .children(notice.map(|text| {
            div()
                .debug_selector(move || format!("{id}-notice"))
                .text_color(color)
                .child(text.to_owned())
        }))
}

/// View-head badge: symbol and `short(access)`, with the full words in a tooltip.
pub(crate) fn badge(id: &'static str, access: &Access, store: &Store, cx: &App) -> Stateful<Div> {
    let tip = words(access, store);
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .items_center()
        .gap(px(5.))
        .child(symbol(level(access), cx))
        .child(
            div()
                .debug_selector(move || format!("{id}-state"))
                .child(short(access)),
        )
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

/// Runs `remedy` and returns what to say and what holds afterwards.
/// Call on the background executor: the mock reads files where it is polled.
pub(crate) async fn act(backend: Arc<dyn Backend>, remedy: Remedy) -> (Option<String>, Access) {
    let notice = match &remedy {
        Remedy::Retry => None,
        Remedy::ConfirmCluster { from } => match backend.confirm_cluster(from.clone()).await {
            Ok(_) => None,
            Err(text) => Some(sentence(text)),
        },
        Remedy::ConfirmEndpoint => match backend.confirm_endpoint().await {
            Ok(_) => None,
            Err(text) => Some(sentence(text)),
        },
        Remedy::TurnReadOnlyOff { seen } => match backend.turn_read_only_off(seen.clone()).await {
            Ok(Access::ReadOnly(_)) => Some(
                "Another window changed this cluster's setting. Read-only is still on; press \
                 again."
                    .into(),
            ),
            Ok(_) => None,
            Err(text) => Some(sentence(text)),
        },
        Remedy::TurnReadOnlyOn | Remedy::SaveReadOnly => match backend.save_read_only().await {
            Ok(()) => None,
            Err(text) => Some(sentence(text)),
        },
    };
    (notice, backend.access().await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kybernetra_cluster::settings::{
        DAMAGED_TEXT, NEWER_TEXT, Store, UNLOCKABLE_TEXT, UNREAD_SETTINGS_TEXT, UNRECORDED_TEXT,
        UNSAVED_TEXT,
    };

    #[test]
    fn only_a_file_that_cannot_be_used_is_to_be_moved_away() {
        let store = Store::temp();
        let path = store.path().unwrap().display().to_string();
        for text in [UNREAD_SETTINGS_TEXT, DAMAGED_TEXT, NEWER_TEXT] {
            let access = Access::Restricted(Restriction::Settings(text));
            let said = words(&access, &store);
            assert!(said.contains(&path), "{said}");
            assert!(said.contains("Move it away"), "{said}");
        }
        for text in [UNRECORDED_TEXT, UNLOCKABLE_TEXT, UNSAVED_TEXT] {
            let access = Access::Restricted(Restriction::Settings(text));
            let said = words(&access, &store);
            assert!(!said.contains(&path), "{said}");
            assert!(!said.contains("Move it away"), "{said}");
        }
    }
}
