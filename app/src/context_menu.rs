//! Choosing a context: the rows of the start screen and of the menu that
//! switches to another one.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, ClickEvent, Context, Div, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement as _, MouseButton, MouseDownEvent, ParentElement as _, Pixels, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    div, prelude::FluentBuilder as _, px,
};
use kybernetra::health::Level;
use kybernetra_cluster::{ContextEntry, Source};

use crate::shell::Shell;
use crate::theme::selected;
use crate::ui::{SMALL, note};

/// Of the menu under a button this wide: the same, unless names could not be
/// read in it.
pub(crate) fn width(button: Pixels) -> Pixels {
    if button >= px(200.) { button } else { px(240.) }
}

pub(crate) struct ContextMenu {
    pub highlight: usize,
    pub focus: FocusHandle,
    pub scroll: ScrollHandle,
    /// What gets the keys back.
    pub from: Option<FocusHandle>,
    /// The context about whose choice the user was warned.
    pub asked: Option<usize>,
    pub _focus_out: Subscription,
}

/// What the menu says, readable without a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuSummary {
    pub highlight: usize,
    pub warning: Option<String>,
}

fn heading(source: Source) -> &'static str {
    match source {
        Source::Demo => "Demo, works offline",
        Source::Kubeconfig => "Kubeconfig",
    }
}

/// One element per context, so that a scroll handle can find it, each in its
/// order. The first of a source brings the heading along.
pub(crate) fn rows(
    id: &'static str,
    contexts: &[ContextEntry],
    highlight: Option<usize>,
    in_use: Option<usize>,
    pick: fn(&mut Shell, usize, &ClickEvent, &mut Window, &mut Context<Shell>),
    cx: &mut Context<Shell>,
) -> Vec<AnyElement> {
    let theme = cx.theme();
    let (hover, muted, accent) = (theme.list_hover, theme.muted_foreground, theme.primary);
    let active = selected(cx);
    let in_menu = in_use.is_some();
    let mut last = None;
    let row = |(ix, entry): (usize, &ContextEntry)| {
        let first = last.replace(entry.source) != Some(entry.source);
        let title = first.then(|| {
            div()
                .px(px(8.))
                .pt(px(if ix == 0 { 4. } else { 10. }))
                .pb(px(4.))
                .text_size(SMALL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(heading(entry.source))
        });
        let row = h_flex()
            .id((id, ix))
            .debug_selector(move || format!("{id}-{ix}"))
            .gap(px(8.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(5.))
            .cursor_pointer()
            .map(|row| {
                if highlight == Some(ix) {
                    row.bg(active)
                } else {
                    row.hover(|row| row.bg(hover))
                }
            })
            // Wrapped, not cut: often only the end tells two of them apart.
            .child(
                v_flex()
                    .debug_selector(move || format!("{id}-name-{ix}"))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(entry.name.clone()),
                    )
                    .children((entry.cluster != entry.name).then(|| {
                        div()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(entry.cluster.clone())
                    }))
                    // In the menu there is no room beside the name.
                    .children((entry.current && in_menu).then(|| {
                        div()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child("current-context")
                    })),
            )
            .children((entry.current && !in_menu).then(|| {
                div()
                    .debug_selector(move || format!("{id}-current-{ix}"))
                    .flex_none()
                    .px(px(6.))
                    .border_1()
                    .border_color(muted.opacity(0.35))
                    .rounded(px(4.))
                    .text_size(SMALL)
                    .text_color(muted)
                    .child("current-context")
            }))
            // At the end, so that the names line up with the one on the button.
            .children((in_use == Some(ix)).then(|| {
                div()
                    .flex_none()
                    .text_color(accent)
                    .font_weight(FontWeight::BOLD)
                    .child("\u{2713}")
            }))
            .on_click(
                cx.listener(move |this, click, window, cx| pick(this, ix, click, window, cx)),
            );
        v_flex()
            .flex_none()
            .children(title)
            .child(row)
            .into_any_element()
    };
    contexts.iter().enumerate().map(row).collect()
}

/// What opens the menu, showing `name`.
pub(crate) fn opener(
    id: &'static str,
    name: impl Into<SharedString>,
    cx: &mut Context<Shell>,
) -> Stateful<Div> {
    let whole = name.into();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .cursor_pointer()
        // In the title bar this would begin to move the window.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, window, cx| {
            if !this.swallowed_click() {
                this.open_context_menu(window, cx);
            }
        }))
        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
}

impl ContextMenu {
    /// Lies over the whole window, so that the click which closes the menu
    /// presses nothing else, `Apply` least of all.
    pub fn backdrop(cx: &mut Context<Shell>) -> Div {
        div()
            .occlude()
            .absolute()
            .inset_0()
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                window.prevent_default(); // the keys go back to where they were
                this.close_context_menu(window, cx);
            }))
    }

    pub fn render(
        &self,
        contexts: &[ContextEntry],
        in_use: Option<usize>,
        warning: Option<String>,
        terminals: bool,
        window: &Window,
        cx: &mut Context<Shell>,
    ) -> Stateful<Div> {
        let rows = rows(
            "menu-context",
            contexts,
            Some(self.highlight),
            in_use,
            Shell::click_context,
            cx,
        );
        let theme = cx.theme();
        let (popover, border, muted) = (theme.popover, theme.border, theme.muted_foreground);
        let foot = match warning {
            Some(text) => Some(note("menu-warning", Level::Warning, text, cx)),
            None if !terminals => None,
            None => Some(
                div()
                    .id("menu-terminals")
                    .debug_selector(|| "menu-terminals".into())
                    .px(px(12.))
                    .py(px(7.))
                    .text_size(px(12.))
                    .text_color(muted)
                    .child("Open terminals stay connected."),
            ),
        };
        v_flex()
            .id("context-menu")
            .debug_selector(|| "context-menu".into())
            .key_context("ContextMenu")
            .track_focus(&self.focus)
            .on_action(cx.listener(Shell::menu_up))
            .on_action(cx.listener(Shell::menu_down))
            .on_action(cx.listener(Shell::menu_confirm))
            .on_action(cx.listener(Shell::menu_cancel))
            .occlude()
            .absolute()
            .max_h(window.viewport_size().height * 0.7)
            .bg(popover)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .shadow_lg()
            .overflow_hidden()
            .child(
                v_flex()
                    .id("menu-contexts")
                    .debug_selector(|| "menu-contexts".into())
                    .flex_1()
                    .min_h_0()
                    .p(px(4.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
            .children(foot.map(|foot| {
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(border)
                    .child(foot)
            }))
    }
}
