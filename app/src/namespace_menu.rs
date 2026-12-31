//! Choosing the namespaces of the table, one, several or all: the field over the
//! table and the menu below it.

use std::collections::BTreeSet;
use std::ops::Range;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    App, Context, Div, Entity, FocusHandle, FontWeight, InteractiveElement as _, MouseDownEvent,
    ParentElement as _, Pixels, Role, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Toggled,
    UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use kybernetra::health::Level;
use kybernetra::navigation::{MAX_NAMESPACES, Scope, is_namespace_name};
use kybernetra::session::{Failure, WatchUpdate};

use crate::shell::{Shell, failure_message};
use crate::sidebar::chevron;
use crate::theme::selected;
use crate::ui::{SMALL, button, keep_end, note, once};

pub(crate) const WIDTH: Pixels = px(300.);
const ROW: Pixels = px(28.);

pub(crate) struct NamespaceMenu {
    pub input: Entity<InputState>,
    pub focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    /// What gets the keys back.
    pub from: Option<FocusHandle>,
    pub current: Scope,
    /// To be shown together; at first those in use.
    pub ticked: BTreeSet<String>,
    /// The user ticked something, so Enter shows what is ticked.
    pub touched: bool,
    /// To choose from without a list: the namespaces in use and the context's own.
    pub known: Vec<String>,
    pub listed: Option<Vec<String>>,
    /// Why there is no list, or no longer a current one.
    pub trouble: Option<String>,
    /// `None` for all namespaces.
    pub choices: Vec<Option<String>>,
    pub highlight: usize,
    /// The arrows chose the highlight, so another list must not move it.
    pub moved: bool,
    /// Reads the namespaces for as long as the menu is open.
    pub _task: Option<Task<()>>,
    pub _query_changes: Subscription,
    pub _focus_out: Subscription,
}

/// What `query` leaves of `names`, the best match first, and of all namespaces.
/// `typed` is whether a name that is not among them can be chosen too. It then comes
/// first: nothing else is what was typed.
fn choices(names: &[String], query: &str, typed: bool) -> Vec<Option<String>> {
    let query = query.trim().to_lowercase();
    let mut found: Vec<_> = names.iter().filter(|name| name.contains(&query)).collect();
    found.sort_by_key(|name| (**name != query, !name.starts_with(&query)));
    let mut choices: Vec<_> = found.into_iter().cloned().map(Some).collect();
    let exact = names.contains(&query);
    let takes = typed && !exact && is_namespace_name(&query);
    if "all namespaces".contains(&query) {
        choices.insert(usize::from(exact), None);
    }
    if takes {
        choices.insert(0, Some(query));
    }
    choices
}

fn scope(choice: Option<String>) -> Scope {
    choice.map_or(Scope::All, Scope::one)
}

impl NamespaceMenu {
    /// What is ticked is always among them, so that it can be unticked.
    fn names(&self) -> Vec<String> {
        let mut names = self.listed.as_ref().unwrap_or(&self.known).clone();
        let more = self.ticked.iter().filter(|name| !names.contains(name));
        let more: Vec<_> = more.cloned().collect();
        names.extend(more);
        names
    }

    /// Whether the cluster has not told its namespaces, so that a typed name has
    /// to be taken as it is.
    fn takes_typed(&self) -> bool {
        self.listed.is_none() && self.trouble.is_some()
    }

    /// Highlights `stay` if it is still offered, else the best match.
    pub fn refresh(&mut self, stay: Option<Option<String>>, cx: &App) {
        let query = self.input.read(cx).value();
        self.choices = choices(&self.names(), &query, self.takes_typed());
        self.highlight = stay
            .and_then(|was| self.choices.iter().position(|choice| *choice == was))
            .unwrap_or(0);
        self.show_highlight();
    }

    pub fn show_highlight(&self) {
        self.scroll
            .scroll_to_item(self.highlight, ScrollStrategy::Nearest);
    }

    pub fn highlighted(&self) -> Option<Option<String>> {
        self.choices.get(self.highlight).cloned()
    }

    /// Ticks `name` or takes its tick away.
    pub fn toggle(&mut self, name: String, cx: &App) {
        if !self.ticked.remove(&name) {
            if self.is_full() {
                return;
            }
            self.ticked.insert(name.clone());
        }
        (self.touched, self.moved) = (true, true);
        self.refresh(Some(Some(name)), cx);
    }

    fn is_full(&self) -> bool {
        self.ticked.len() >= MAX_NAMESPACES
    }

    /// The ticked ones, once the user has ticked any.
    pub fn picked(&self) -> Option<Scope> {
        let ticked = self.touched.then(|| self.ticked.clone())?;
        Scope::of(ticked)
    }

    /// What Enter shows: what is ticked, or else the highlighted one alone.
    pub fn confirmed(&self, cx: &App) -> Option<Scope> {
        if let Some(scope) = self.picked() {
            return Some(scope);
        }
        let highlighted = self.highlighted()?;
        // Opening the menu and pressing Enter must not narrow several to one.
        let untouched = !self.touched && !self.moved && self.input.read(cx).value().is_empty();
        let in_use = (highlighted.as_ref()).is_some_and(|name| self.ticked.contains(name));
        Some(match highlighted {
            _ if untouched && in_use => self.current.clone(),
            choice => scope(choice),
        })
    }

    pub fn update(&mut self, update: WatchUpdate, cx: &App) {
        match update {
            WatchUpdate::Snapshot(rows) | WatchUpdate::Partial { rows, .. } => {
                let names = rows.into_iter().map(|row| row.name);
                self.listed = Some(names.filter(|name| !name.is_empty()).collect());
                self.trouble = None;
            }
            // Only several watches read together tell this.
            WatchUpdate::Refused(_) => {}
            WatchUpdate::Failed(failure) => self.trouble = Some(failure_message(&failure)),
            WatchUpdate::WatchDenied(reason) => {
                self.trouble = Some(failure_message(&Failure::Forbidden(reason)));
            }
        }
        // What was the best match of a query may no longer be it.
        let stays = self.moved || self.input.read(cx).value().is_empty();
        self.refresh(self.highlighted().filter(|_| stays), cx);
    }

    fn foot(&self, cx: &App) -> Option<Stateful<Div>> {
        let (level, text) = match &self.trouble {
            Some(why) if self.takes_typed() => (
                Level::Warning,
                format!("{why}. Type the full name of a namespace to use it."),
            ),
            Some(why) => (Level::Warning, why.clone()),
            None if self.listed.is_none() => (Level::Neutral, "Loading namespaces\u{2026}".into()),
            None if self.choices.is_empty() => (Level::Neutral, "No matching namespaces".into()),
            None => return None,
        };
        Some(note("namespace-menu-note", level, text, cx))
    }

    pub fn rows(&self, range: Range<usize>, cx: &mut Context<Shell>) -> Vec<Stateful<Div>> {
        let theme = cx.theme();
        let (hover, accent, active) = (theme.list_hover, theme.primary, selected(cx));
        let muted = theme.muted_foreground;
        let end = range.end.min(self.choices.len());
        let typed = self.takes_typed();
        (range.start.min(end)..end)
            .map(|ix| {
                let choice = self.choices[ix].clone();
                let title = SharedString::from(match &choice {
                    Some(name)
                        if typed && !self.known.contains(name) && !self.ticked.contains(name) =>
                    {
                        format!("Use \u{201c}{name}\u{201d}")
                    }
                    choice => scope(choice.clone()).title(),
                });
                let tick = choice.clone().map(|name| {
                    let ticked = self.ticked.contains(&name);
                    // Wider than it looks, so that a near miss does not choose the row.
                    h_flex()
                        .id(("namespace-tick", ix))
                        .debug_selector(move || format!("namespace-tick-{ix}"))
                        .role(Role::CheckBox)
                        .aria_label(SharedString::from(name.clone()))
                        .aria_toggled(if ticked {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .flex_none()
                        .h_full()
                        .w(px(32.))
                        .justify_center()
                        .child(
                            h_flex()
                                .size(px(15.))
                                .justify_center()
                                .border_1()
                                .border_color(if ticked { accent } else { muted })
                                .rounded(px(4.))
                                .text_size(SMALL)
                                .text_color(accent)
                                .font_weight(FontWeight::BOLD)
                                .children(ticked.then_some("\u{2713}")),
                        )
                        .tooltip(|window, cx| {
                            Tooltip::new("Show together with others (Space)").build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation(); // the row chooses it alone
                            this.tick_namespace(name.clone(), cx);
                        }))
                });
                let whole = title.clone();
                h_flex()
                    .id(("namespace", ix))
                    .debug_selector(move || format!("namespace-{ix}"))
                    .w_full()
                    .h(ROW)
                    .pr(px(8.))
                    .when(tick.is_none(), |row| row.pl(px(32.)))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .map(|row| {
                        if self.highlight == ix {
                            row.bg(active)
                        } else {
                            row.hover(|row| row.bg(hover))
                        }
                    })
                    .children(tick)
                    .child(
                        keep_end(div())
                            .flex_1()
                            .when(choice.is_none(), |name| {
                                name.font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(title),
                    )
                    .children(
                        (choice.is_none() && self.current == Scope::All && self.ticked.is_empty())
                            .then(|| {
                                div()
                                    .flex_none()
                                    .text_color(accent)
                                    .font_weight(FontWeight::BOLD)
                                    .child("\u{2713}")
                            }),
                    )
                    .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
                    .on_click(cx.listener(once(move |this, window, cx| {
                        this.choose_scope(scope(choice.clone()), window, cx)
                    })))
            })
            .collect()
    }

    /// Lies over the whole window, as that of the context menu does.
    pub fn backdrop(cx: &mut Context<Shell>) -> Div {
        div()
            .occlude()
            .absolute()
            .inset_0()
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                window.prevent_default(); // the keys go back to where they were
                this.close_namespace_menu(window, cx);
            }))
    }

    pub fn render(&self, window: &Window, cx: &mut Context<Shell>) -> Stateful<Div> {
        let theme = cx.theme();
        let (popover, border) = (theme.popover, theme.border);
        let room = (window.viewport_size().height * 0.5).max(ROW);
        let count = self.choices.len();
        let foot = self.foot(cx);
        let full = self.is_full().then(|| {
            let text = format!("No more than {MAX_NAMESPACES} can be shown together");
            note("namespace-menu-full", Level::Neutral, text, cx)
        });
        let show = self.picked().map(|scope| {
            let label = match scope.names().len() {
                1 => "Show 1 namespace".into(),
                count => format!("Show {count} namespaces"),
            };
            button(
                "namespace-show",
                IconName::Check,
                label,
                Some("\u{21b5}"),
                cx,
            )
            .justify_center()
            .on_click(cx.listener(once(move |this, window, cx| {
                this.choose_scope(scope.clone(), window, cx)
            })))
        });
        v_flex()
            .id("namespace-menu")
            .debug_selector(|| "namespace-menu".into())
            .key_context("NamespaceMenu")
            .track_focus(&self.focus)
            .on_action(cx.listener(Shell::menu_up))
            .on_action(cx.listener(Shell::menu_down))
            .on_action(cx.listener(Shell::menu_toggle))
            .on_action(cx.listener(Shell::menu_confirm))
            .on_action(cx.listener(Shell::menu_cancel))
            // Clicks on padding or a note keep the keys in the query.
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                window.prevent_default();
                this.focus_namespace_query(window, cx);
            }))
            .occlude()
            .absolute()
            .w(WIDTH)
            .p(px(6.))
            .gap(px(4.))
            .bg(popover)
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .shadow_lg()
            .overflow_hidden()
            .child(Input::new(&self.input))
            .child(
                uniform_list(
                    "namespaces",
                    count,
                    cx.processor(|this, range, _, cx| this.namespace_rows(range, cx)),
                )
                .h((ROW * count as f32).min(room))
                .track_scroll(&self.scroll),
            )
            .children(foot)
            .children(full)
            .children(show)
    }
}

/// What opens the menu: a field with a border, so that it looks like something to
/// choose from, no wider than `room`.
pub(crate) fn field(scope: &Scope, open: bool, room: Pixels, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let (accent, muted) = (theme.primary, theme.muted_foreground);
    let title = SharedString::from(scope.title());
    let names = Vec::from_iter(scope.names());
    let tip = SharedString::from(match &names[..] {
        [_, _, ..] => format!("{title}: {} (n)", names.join(", ")),
        _ => format!("Namespace: {title} (n)"),
    });
    h_flex()
        .id("namespace-button")
        .debug_selector(|| "namespace-button".into())
        .role(Role::Button)
        .aria_label(tip.clone())
        .relative()
        .max_w(room)
        .h(px(26.))
        .gap(px(6.))
        .pl(px(10.))
        .pr(px(6.))
        .border_1()
        .border_color(if open { accent } else { theme.border })
        .rounded(px(6.))
        .cursor_pointer()
        .when(!open, |field| {
            field.hover(move |field| field.border_color(muted))
        })
        // Without room for both, the name says enough.
        .children(
            (names.len() == 1 && room >= px(200.))
                .then(|| div().flex_none().text_color(muted).child("Namespace")),
        )
        .child(
            keep_end(div())
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(chevron(open, if open { accent } else { muted }))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

#[cfg(test)]
mod tests {
    use super::choices;

    fn said(names: &[&str], query: &str, typed: bool) -> Vec<String> {
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let found = choices(&names, query, typed).into_iter();
        found
            .map(|choice| choice.unwrap_or_else(|| "*".into()))
            .collect()
    }

    #[test]
    fn the_best_match_comes_first() {
        let names = ["all", "default", "payments", "pay", "team-pay"];
        assert_eq!(
            said(&names, "", false),
            ["*", "all", "default", "payments", "pay", "team-pay"]
        );
        assert_eq!(
            said(&names, " PAY ", false),
            ["pay", "payments", "team-pay"]
        );
        assert_eq!(said(&names, "all", false), ["all", "*"]);
        assert_eq!(said(&names, "al", false), ["*", "all"]);
    }

    #[test]
    fn a_typed_name_counts_only_without_a_list_and_when_it_can_be_one() {
        assert!(said(&["payments"], "orders", false).is_empty());
        assert_eq!(said(&["payments"], "pay", true), ["pay", "payments"]);
        assert_eq!(said(&["payments"], "a", true), ["a", "*", "payments"]);
        assert_eq!(said(&["payments"], "name", true), ["name", "*"]);
        assert_eq!(said(&["payments"], "payments", true), ["payments"]);
        for bad in ["-a", "a-", "a/b", "a.b", "a b", &"a".repeat(64)] {
            assert!(said(&["payments"], bad, true).is_empty(), "{bad}");
        }
    }
}
