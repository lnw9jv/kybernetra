//! What the resource table says, and how a row looks.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::{
    App, Div, ElementId, FontWeight, InteractiveElement as _, ParentElement as _, Pixels,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use kybernetra::catalog::{Resource, kind_title};
use kybernetra::health::{Level, age, has_health, is_node};
use kybernetra::session::Row;

use crate::theme::palette;
use crate::ui::{SMALL, keep_end, symbol};

const AGE_WIDTH: f32 = 54.;
const NONE: &str = "\u{2014}";

/// Every row is one line of this height.
pub const ROW: Pixels = px(29.);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cells {
    pub name: String,
    /// `None` for a kind that has no such column, as is `status`. For a Node its
    /// status says it.
    pub ready: Option<String>,
    pub status: Option<String>,
    pub age: String,
}

/// `opens` is whether rows of this kind lead to details, which need a UID.
pub fn cells(row: &Row, resource: &Resource, opens: bool, now: i64) -> Cells {
    let health = has_health(resource).then_some(row.health.as_ref());
    let say = |text: fn(&kybernetra::health::Health) -> String| {
        health.map(|health| health.map_or_else(|| NONE.into(), text))
    };
    Cells {
        name: if row.name.is_empty() {
            "Incomplete: missing name".into()
        } else if opens && row.uid.is_empty() {
            format!("{} (Incomplete: missing UID)", row.name)
        } else {
            row.name.clone()
        },
        ready: say(|health| format!("{}/{}", health.ready, health.desired))
            .filter(|_| !is_node(resource)),
        status: say(|health| health.status.clone()),
        age: age(row.created, now),
    }
}

/// The kind, how many there are, and how many need a look.
pub fn heading(
    resource: &Resource,
    items: &[Resource],
    rows: &[Row],
) -> (String, usize, Option<String>) {
    let attention = rows
        .iter()
        .filter_map(|row| row.health.as_ref())
        .filter(|health| health.level.needs_attention())
        .count();
    (
        kind_title(resource, items),
        rows.len(),
        (attention > 0).then(|| {
            // A node short of disk is ready all the same.
            let what = if is_node(resource) {
                "with problems"
            } else {
                "not ready"
            };
            format!("{attention} {what}")
        }),
    )
}

/// Whether a table this wide has room for ages beside ready and status.
pub fn show_age(table: Pixels, has_health: bool) -> bool {
    !has_health || table >= px(420.)
}

/// How wide the status is. Its long words, such as `CreateContainerConfigError`,
/// are the ones that tell most, so they are cut only when space is short.
pub fn status_width(table: Pixels) -> Pixels {
    px(match f32::from(table) {
        560.0.. => 190.,
        420.0.. => 144.,
        _ => 112.,
    })
}

/// Unix seconds, by this machine's clock.
pub(crate) fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() as i64)
}

/// The columns a table has room for.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Only where the rows can be of several namespaces.
    pub namespace: Option<Pixels>,
    ready: bool,
    status: Option<Pixels>,
    /// Which of the rows' extra columns, and how wide.
    pub extra: Vec<(usize, Pixels)>,
    age: bool,
}

/// About how wide `chars` letters are. A cell that is wider after all is cut,
/// and whole under the pointer.
fn wide(chars: usize) -> f32 {
    chars as f32 * 7.4
}

/// As wide as the longest cell needs, within bounds. The names come first, for they
/// often differ only at the end, then the extra columns in their order.
/// `namespaces` is whether the rows can be of several, and then the column that
/// tells them apart outlasts Age and Ready.
pub fn layout(table: Pixels, kind: Option<&Resource>, rows: &[Row], namespaces: bool) -> Layout {
    let with_health = kind.is_some_and(has_health);
    let space = f32::from(table);
    let longest = |text: &dyn Fn(&Row) -> usize| rows.iter().map(text).max().unwrap_or(0);
    let status = with_health.then(|| {
        let words = longest(&|row| {
            row.health
                .as_ref()
                .map_or(0, |health| health.status.chars().count())
        });
        // Beside the text its symbol, and never less than its title.
        px((wide(words) + 15.).max(60.)).min(status_width(table))
    });
    let namespace = namespaces.then(|| {
        let names = longest(&|row| row.namespace.as_ref().map_or(0, |ns| ns.chars().count()));
        px(wide(names).clamp(72., (space / 4.).max(72.)))
    });
    let taken = 26. + 110. // the narrowest name
        + namespace.map_or(0., |width| f32::from(width) + 10.)
        + status.map_or(0., |width| f32::from(width) + 10.);
    let fits = |more: f32| !namespaces || taken + more <= space;
    let ready = with_health && !kind.is_some_and(is_node) && fits(56.);
    let age = show_age(table, with_health) && fits(AGE_WIDTH + 10. + if ready { 56. } else { 0. });
    let name = wide(longest(&|row| row.name.chars().count())).clamp(110., (space * 0.6).max(110.));
    let mut left = space - 26. - name;
    left -= namespace.map_or(0., |width| f32::from(width) + 10.);
    left -= status.map_or(0., |status| f32::from(status) + 10.);
    left -= if ready { 56. } else { 0. } + if age { AGE_WIDTH + 10. } else { 0. };
    let titles = rows.first().map(|row| row.extra.columns.iter());
    let mut extra = Vec::new();
    for (ix, column) in titles.into_iter().flatten().enumerate() {
        let cells = longest(&|row| {
            let cell = row.extra.cells.get(ix);
            cell.map_or(0, |cell| cell.chars().count())
        });
        // In steps, so that one more digit does not move the whole table.
        let wanted = (wide(cells.max(column.title.chars().count())).max(36.) / 8.).ceil() * 8.;
        // One long cell must not keep the other columns out.
        let width = wanted.min((space / 4.).max(96.));
        if width + 10. <= left {
            left -= width + 10.;
            extra.push((ix, width, wanted));
        }
    }
    // What is left then goes to those that were cut.
    let extra = extra.into_iter().map(|(ix, width, wanted)| {
        let more = (wanted - width).min(left);
        left -= more;
        (ix, px(width + more))
    });
    let extra = extra.collect();
    Layout {
        namespace,
        ready,
        status,
        extra,
        age,
    }
}

impl Layout {
    /// The cells of a line: the name takes what the others leave.
    fn line(
        &self,
        namespace: Div,
        name: Div,
        ready: Div,
        status: Div,
        extra: impl Fn(usize) -> Div,
        age: Div,
    ) -> Vec<Div> {
        let mut cells = Vec::new();
        cells.extend(
            self.namespace
                .map(|width| namespace.flex_none().w(width).truncate()),
        );
        cells.push(name.flex_1().min_w(px(110.)).truncate());
        if self.ready {
            cells.push(ready.flex_none().w(px(46.)).text_right());
        }
        cells.extend(self.status.map(|width| status.flex_none().w(width)));
        for (ix, width) in &self.extra {
            cells.push(extra(*ix).flex_none().w(*width));
        }
        if self.age {
            cells.push(age.flex_none().w(px(AGE_WIDTH)).text_right());
        }
        cells
    }
}

/// Cut to its column, and whole under the pointer.
fn clipped(id: impl Into<ElementId>, text: String, tip: Option<&'static str>) -> Stateful<Div> {
    let text = SharedString::from(text);
    let tip = tip.map_or_else(|| text.clone(), SharedString::from);
    div()
        .id(id)
        .truncate()
        .child(text)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
}

pub(crate) fn head(layout: &Layout, rows: &[Row], cx: &App) -> Div {
    let columns = rows.first().map(|row| row.extra.columns.clone());
    let columns = columns.unwrap_or_default();
    h_flex()
        .flex_none()
        .h(px(26.))
        .gap(px(10.))
        .pl(px(12.))
        .pr(px(14.))
        .border_b_1()
        .border_color(cx.theme().border)
        .text_size(SMALL)
        .text_color(cx.theme().muted_foreground)
        .children(layout.line(
            div().child("Namespace"),
            div().child("Name"),
            div().child("Ready"),
            div().child("Status"),
            |ix| {
                let column = &columns[ix];
                div()
                    .when(column.number, |cell| cell.text_right())
                    .truncate()
                    .child(SharedString::from(&column.title))
            },
            div().child("Age"),
        ))
}

/// The cells of `row`. A healthy row is quiet, so that the others stand out.
pub(crate) fn row_cells(
    layout: &Layout,
    kind: &Resource,
    row: &Row,
    cells: Cells,
    cx: &App,
) -> Vec<Div> {
    let muted = cx.theme().muted_foreground;
    let level = row.health.as_ref().map(|health| health.level);
    let color = level
        .filter(|level| level.needs_attention())
        .map(|level| palette(cx).level(level));
    let cell = |part: &str| {
        let selector = format!("row-{}-{}", part.to_lowercase(), row.name);
        div().debug_selector(move || selector)
    };
    layout.line(
        // Often only the end tells two of them apart.
        cell("namespace").text_color(muted).child(keep_end(clipped(
            "namespace",
            row.namespace.clone().unwrap_or_default(),
            None,
        ))),
        cell("name")
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(12.))
            .child(clipped("name", cells.name, None)),
        div()
            .text_color(color.unwrap_or(cx.theme().foreground))
            .children(cells.ready),
        cell("status")
            .flex()
            .items_center()
            .gap(px(6.))
            .text_color(color.unwrap_or(muted))
            .children(level.map(|level| symbol(level, cx)))
            .children(
                cells
                    .status
                    .map(|text| clipped("status", text, None).flex_1().min_w_0()),
            ),
        |ix| {
            let Some((column, text)) = row.extra.iter().nth(ix) else {
                return div();
            };
            let known = !text.is_empty();
            let text = if known { text } else { NONE };
            let tip = (!known && is_node(kind) && column.title == "Pods")
                .then_some("Not counted. It takes permission to list Pods in all namespaces.");
            cell(&column.title)
                .text_color(muted)
                .when(column.number, |cell| cell.text_right())
                .child(clipped(("extra", ix), text.into(), tip))
        },
        cell("age")
            .text_color(muted)
            .child(clipped("age", cells.age, None)),
    )
}

pub(crate) fn title(
    (kind, count, attention): (String, usize, Option<String>),
    counted: bool,
    namespace: Option<Stateful<Div>>,
    cx: &App,
) -> Div {
    h_flex()
        .flex_none()
        .gap(px(10.))
        .pl(px(12.))
        .pr(px(14.))
        .pt(px(12.))
        .pb(px(8.))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(SharedString::from(kind)),
        )
        .when(counted, |title| {
            title.child(
                div()
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(count.to_string()),
            )
        })
        .children(attention.map(|text| {
            h_flex()
                .debug_selector(|| "table-attention".into())
                .flex_none()
                .gap(px(6.))
                .text_color(palette(cx).level(Level::Warning))
                .child(symbol(Level::Warning, cx))
                .child(text)
        }))
        // At the far end, over what it changes.
        .children(namespace.map(|field| div().flex_1().flex().justify_end().child(field)))
}
