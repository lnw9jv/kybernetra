//! The sidebar: which context, and its kinds by group.

use std::collections::HashMap;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    App, Context, Div, FontWeight, Hsla, InteractiveElement as _, ParentElement as _, Stateful,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, rgb,
};
use kybernetra::catalog::Resource;
use kybernetra::sections::{Group, sections};

use crate::chrome::fill;
use crate::shell::Shell;
use crate::theme::palette;
use crate::ui::{SMALL, keep_end};

/// The groups the user opened or closed. The others are as they start.
#[derive(Default)]
pub(crate) struct Groups(HashMap<Group, bool>);

impl Groups {
    fn is_open(&self, group: &Group) -> bool {
        self.0.get(group).copied().unwrap_or(group.starts_open())
    }

    pub fn toggle(&mut self, group: &Group) {
        let open = self.is_open(group);
        self.0.insert(group.clone(), !open);
    }

    pub fn open(&mut self, group: Group) {
        self.0.insert(group, true);
    }
}

/// A line of the sidebar.
pub(crate) enum Line {
    Heading {
        group: Group,
        count: usize,
        open: bool,
        /// The kind on screen is in here, and out of sight.
        hides_chosen: bool,
    },
    /// The position among the items, and the name.
    Kind(usize, String),
}

pub(crate) fn lines(items: &[Resource], groups: &Groups, chosen: Option<&Resource>) -> Vec<Line> {
    let mut lines = Vec::new();
    for section in sections(items) {
        let open = groups.is_open(&section.group);
        let is_chosen =
            |(ix, _): &(usize, String)| chosen.is_some_and(|chosen| items[*ix].same_kind(chosen));
        lines.push(Line::Heading {
            count: section.kinds.len(),
            open,
            hides_chosen: !open && section.kinds.iter().any(is_chosen),
            group: section.group,
        });
        if open {
            let kinds = section.kinds.into_iter();
            lines.extend(kinds.map(|(ix, name)| Line::Kind(ix, name)));
        }
    }
    lines
}

macro_rules! drawing {
    ($path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path fill="none" stroke="black" stroke-width="1.3" stroke-linejoin="round" stroke-linecap="round" d=""#,
            $path,
            r#""/></svg>"#
        )
        .as_bytes()
    };
}

const DOWN: &[u8] = drawing!("M4 6l4 4 4-4");
const RIGHT: &[u8] = drawing!("M6 4l4 4-4 4");
const UP: &[u8] = drawing!("M4 10l4-4 4 4");

fn picture(resource: &Resource) -> &'static [u8] {
    match Group::of(resource) {
        Group::Workloads if resource.kind == "Pod" => {
            drawing!(
                "M8 1.500l6 3.300v6.400l-6 3.300-6-3.300V4.800zM2 4.800l6 3.300 6-3.300M8 8.100v6.400"
            )
        }
        Group::Workloads if resource.kind == "ReplicaSet" => {
            drawing!("M5.500 5.500h9v9h-9zM10.500 5.500v-4h-9v9h4")
        }
        Group::Workloads => {
            drawing!(
                "M8 1.500 14.500 5 8 8.500 1.500 5zM1.500 8 8 11.500 14.500 8M1.500 11 8 14.500 14.500 11"
            )
        }
        Group::Network => {
            drawing!(
                "M6 1.500h4v4H6zM1.500 10.500h4v4h-4zM10.500 10.500h4v4h-4zM8 5.500V8M3.500 10.500V8h9v2.500"
            )
        }
        Group::Config => drawing!("M3 1.500h6.500L13 5v9.500H3zM5.500 8h5M5.500 11h5"),
        Group::Storage => {
            drawing!(
                "M2.500 4c0-3 11-3 11 0v8c0 3-11 3-11 0zM2.500 4c0 3 11 3 11 0M2.500 8c0 3 11 3 11 0"
            )
        }
        Group::Access => drawing!(
            "M8 1.500l5.500 2v4c0 3.500-2.500 5.800-5.500 7-3-1.200-5.500-3.500-5.500-7v-4z"
        ),
        Group::Cluster => drawing!("M1.500 2h13v5h-13zM1.500 9h13v5h-13zM4 4.500h.1M4 11.500h.1"),
        Group::Api(_) => drawing!("M8 1.500 14.500 8 8 14.500 1.500 8z"),
    }
}

fn icon(picture: &[u8], size: f32, color: Hsla) -> Icon {
    Icon::default()
        .data(picture)
        .size(px(size))
        .text_color(color)
}

fn dim(cx: &App) -> Hsla {
    rgb(palette(cx).glass_dim).into()
}

/// Points down, and up while what it opens is open.
pub(crate) fn chevron(open: bool, color: Hsla) -> Icon {
    icon(if open { UP } else { DOWN }, 14., color)
}

/// What the button that opens the context menu shows. A field with a border, not
/// a row of the sidebar, so that it looks like something to choose from.
pub(crate) fn context_label(name: String, source: String, open: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let (accent, muted) = (theme.primary, theme.muted_foreground);
    let line = |text: String| keep_end(div()).child(text);
    h_flex()
        .gap(px(6.))
        .pl(px(12.))
        .pr(px(8.))
        .py(px(5.))
        .border_1()
        .border_color(if open { accent } else { theme.border })
        .rounded(px(8.))
        .bg(theme.popover)
        .shadow_xs()
        .when(!open, |field| {
            field.hover(move |field| field.border_color(muted))
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(line(name).font_weight(FontWeight::SEMIBOLD))
                .child(line(source).text_size(SMALL).text_color(muted)),
        )
        .child(chevron(open, if open { accent } else { muted }))
}

pub(crate) fn heading(
    group: Group,
    count: usize,
    open: bool,
    hides_chosen: bool,
    cx: &mut Context<Shell>,
) -> Div {
    let (dim, hover) = (dim(cx), fill(cx).opacity(0.5));
    let foreground = cx.theme().foreground;
    let color = if hides_chosen { foreground } else { dim };
    let title = gpui_kit::SharedString::from(group.title().to_string());
    let selector = format!("group-{title}");
    let row = h_flex()
        .id(gpui_kit::ElementId::Name(selector.clone().into()))
        .debug_selector(move || selector)
        .gap(px(4.))
        .px(px(6.))
        .py(px(3.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |row| row.bg(hover).text_color(foreground))
        .text_size(SMALL)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(icon(if open { DOWN } else { RIGHT }, 12., color))
        .child(div().flex_1().min_w_0().truncate().child(title.clone()))
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .children((!open).then(|| div().flex_none().text_color(dim).child(count.to_string())))
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.swallowed_click() {
                this.toggle_group(&group, cx);
            }
        }));
    // Not a margin, which the scrolled height would leave out.
    div().flex_none().pt(px(8.)).child(row)
}

/// `selector` is the name the row goes by in tests.
pub(crate) fn kind(
    ix: usize,
    resource: &Resource,
    name: String,
    is_chosen: bool,
    selector: String,
    cx: &App,
) -> Stateful<Div> {
    let name = gpui_kit::SharedString::from(name);
    let whole = name.clone();
    let active = fill(cx);
    let color = if is_chosen {
        cx.theme().primary
    } else {
        dim(cx)
    };
    h_flex()
        .id(("kind", ix))
        .debug_selector(move || selector)
        .flex_none()
        .gap(px(8.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        // Hover would replace the active tint, so a click would look undone.
        .map(|row| {
            if is_chosen {
                row.bg(active).font_weight(FontWeight::SEMIBOLD)
            } else {
                row.hover(move |row| row.bg(active.opacity(0.5)))
            }
        })
        .child(icon(picture(resource), 14., color))
        .child(div().flex_1().min_w_0().truncate().child(name))
        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_group_tells_that_it_hides_the_kind_on_screen() {
        let kind = |group: &str, kind: &str| Resource {
            group: group.into(),
            version: "v1".into(),
            kind: kind.into(),
            singular: kind.to_lowercase(),
            plural: format!("{}s", kind.to_lowercase()),
            short_names: vec![],
            namespaced: true,
        };
        let items = [kind("", "Pod"), kind("a.example", "Widget")];
        let hides = |groups: &Groups| -> Vec<bool> {
            let lines = lines(&items, groups, Some(&items[0])).into_iter();
            lines
                .filter_map(|line| match line {
                    Line::Heading { hides_chosen, .. } => Some(hides_chosen),
                    Line::Kind(..) => None,
                })
                .collect()
        };
        let mut groups = Groups::default();
        assert_eq!(hides(&groups), [false, false]);
        groups.toggle(&Group::Workloads);
        assert_eq!(hides(&groups), [true, false]);
    }
}
