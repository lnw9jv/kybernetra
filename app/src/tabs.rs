//! The row of tabs: the app itself, called Resources, and the open terminals.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    App, Context, Div, Entity, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, div, prelude::FluentBuilder as _,
};

use crate::shell::Shell;
use crate::terminal::TerminalView;

/// As many as Cmd-2 to Cmd-9 reach.
pub const MAX_TERMINALS: usize = 8;

/// Each terminal keeps the connection it was opened on, so nothing that
/// happens in Resources reaches it.
#[derive(Default)]
pub(crate) struct Tabs {
    terminals: Vec<(Entity<TerminalView>, Subscription)>,
    /// The terminal on screen. `None` is Resources.
    shown: Option<usize>,
}

impl Tabs {
    pub fn shown(&self) -> Option<&Entity<TerminalView>> {
        self.terminals.get(self.shown?).map(|(view, _)| view)
    }

    pub fn is_full(&self) -> bool {
        self.terminals.len() >= MAX_TERMINALS
    }

    /// How many terminals have a session that closing them would end.
    pub fn sessions(&self, cx: &App) -> usize {
        let open = |(view, _): &&(Entity<TerminalView>, _)| !view.read(cx).has_ended();
        self.terminals.iter().filter(open).count()
    }

    pub fn add(&mut self, view: Entity<TerminalView>, events: Subscription) {
        self.shown = Some(self.terminals.len());
        self.terminals.push((view, events));
    }

    /// Shows tab `tab`, counted from Resources, which is 0. `false` if there is
    /// none, or it is on screen already.
    pub fn show(&mut self, tab: usize) -> bool {
        let shown = tab.checked_sub(1);
        if tab > self.terminals.len() || shown == self.shown {
            return false;
        }
        self.shown = shown;
        true
    }

    /// The tab after or before the one on screen, around the ends.
    pub fn next(&self, forward: bool) -> usize {
        let count = self.terminals.len() + 1;
        let shown = self.shown.map_or(0, |ix| ix + 1);
        (shown + if forward { 1 } else { count - 1 }) % count
    }

    /// Lets go of the terminal on screen. Resources is then, never another
    /// terminal, which might take keys meant for this one.
    pub fn remove_shown(&mut self) {
        if let Some(ix) = self.shown.take() {
            drop(self.terminals.remove(ix));
        }
    }

    /// What the tabs say, and which is on screen.
    pub fn summary(&self, cx: &App) -> (Vec<String>, usize) {
        let terminals = self.terminals.iter().map(|(view, _)| {
            let (name, place) = view.read(cx).tab();
            format!("{name}, {place}")
        });
        let labels = std::iter::once("Resources".into()).chain(terminals);
        (labels.collect(), self.shown.map_or(0, |ix| ix + 1))
    }

    /// Nothing while there is only Resources.
    pub fn render(&self, cx: &mut Context<Shell>) -> Option<Div> {
        if self.terminals.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (active, hover, muted, border) = (
            theme.list_active,
            theme.list_hover,
            theme.muted_foreground,
            theme.border,
        );
        let shown = self.shown.map_or(0, |ix| ix + 1);
        // They share the width, so that every tab is on screen.
        let tab = |ix: usize, cx: &mut Context<Shell>| {
            h_flex()
                .id(("tab", ix))
                .debug_selector(move || format!("tab-{ix}"))
                .flex_1()
                .min_w_0()
                .gap_1()
                .px_2()
                .py_1()
                .border_r_1()
                .border_color(border)
                .map(|tab| {
                    if ix == shown {
                        tab.bg(active)
                    } else {
                        tab.hover(|tab| tab.bg(hover))
                    }
                })
                .on_click(cx.listener(move |this, _, window, cx| this.show_tab(ix, window, cx)))
        };
        let mut row = h_flex()
            .flex_none()
            .items_stretch()
            .border_b_1()
            .border_color(border)
            .child(tab(0, cx).child(div().truncate().child("1 Resources")));
        for (ix, (view, _)) in (1..).zip(&self.terminals) {
            let view = view.read(cx);
            let (name, place) = view.tab();
            let full = SharedString::from(view.header());
            let close = div()
                .id(("tab-close", ix))
                .debug_selector(move || format!("tab-close-{ix}"))
                .flex_none()
                .px_1()
                .rounded_md()
                .hover(|close| close.bg(hover))
                .child("\u{d7}")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation(); // not a click on the tab as well
                    this.close_tab(ix, window, cx);
                }));
            row = row.child(
                tab(ix, cx)
                    .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(format!("{} {name}", ix + 1)))
                            .child(div().truncate().text_sm().text_color(muted).child(place)),
                    )
                    .child(close),
            );
        }
        Some(row)
    }
}
