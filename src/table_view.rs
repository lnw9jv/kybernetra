//! Which rows of a list are shown, and in what order. The list itself stays as it
//! was read: this only points into it.

use std::cmp::Ordering;

use crate::catalog::Resource;
use crate::columns::{find, nth};
use crate::session::Row;

/// What a table can be sorted by. An extra column is known by its title and, as
/// two may share one, by which of these it is: a new list may put it elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SortBy {
    Namespace,
    Name,
    Ready,
    Status,
    Age,
    Extra(String, usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Term {
    /// Part of a name or namespace, in lower case.
    Text(String),
    Label(String, String),
}

/// Smaller comes first, so numbers come before text. A number has with it its whole
/// part, for an `f64` cannot tell large ones apart.
#[derive(PartialEq, PartialOrd)]
enum Value<'a> {
    Number(f64, i128),
    Ready(u32, u32),
    Text(&'a str),
}

#[derive(Default)]
pub struct TableView {
    terms: Vec<Term>,
    status: Option<(&'static str, String)>,
    /// And whether the largest comes first.
    sort: Option<(SortBy, bool)>,
    /// Indices into the rows. `None` for all of them as they are.
    order: Option<Vec<usize>>,
    len: usize,
}

/// The title of the column that the filter of this kind reads.
pub fn filter_title(resource: &Resource) -> &'static str {
    let is_event =
        resource.plural == "events" && matches!(resource.group.as_str(), "" | "events.k8s.io");
    if is_event { "Type" } else { "Status" }
}

/// What a row says under `title`, in a column of ours or of the server's.
fn status<'a>(row: &'a Row, title: &str) -> Option<&'a str> {
    if let Some(health) = &row.health {
        return Some(&health.status);
    }
    let mut cells = row.extra.iter();
    let (_, text) = cells.find(|(column, _)| column.title.eq_ignore_ascii_case(title))?;
    Some(text).filter(|text| !text.is_empty())
}

fn is_status(title: &str) -> bool {
    title.eq_ignore_ascii_case("Status")
}

/// Every status there is, for a kind that has any.
pub fn statuses(rows: &[Row], title: &str) -> Vec<String> {
    let mut found: Vec<_> = rows.iter().filter_map(|row| status(row, title)).collect();
    found.sort_unstable();
    found.dedup();
    found.into_iter().map(String::from).collect()
}

/// A row that has the extra columns of the table. The first may have none: of several
/// namespaces, the server may have failed to print one.
pub fn printed_row(rows: &[Row]) -> Option<&Row> {
    rows.iter().find(|row| !row.extra.columns.is_empty())
}

/// Whether the server prints a status for these rows.
pub fn has_status_column(rows: &[Row]) -> bool {
    printed_row(rows).is_some_and(|row| row.extra.columns.iter().any(|c| is_status(&c.title)))
}

/// Which of the columns with this title the one at `ix` is.
pub fn extra_column(row: &Row, ix: usize) -> Option<SortBy> {
    let column = row.extra.columns.get(ix).filter(|c| c.sortable)?;
    let nth = nth(&row.extra.columns, ix);
    Some(SortBy::Extra(column.title.clone(), nth))
}

/// Where that column is, if it can still be sorted by.
fn position(row: &Row, title: &str, nth: usize) -> Option<usize> {
    find(&row.extra.columns, title, nth).filter(|ix| row.extra.columns[*ix].sortable)
}

fn value<'a>(row: &'a Row, by: &SortBy) -> Option<Value<'a>> {
    let known = |text: &'a str| (!text.is_empty()).then_some(Value::Text(text));
    let health = row.health.as_ref();
    match by {
        SortBy::Namespace => known(row.namespace.as_deref()?),
        SortBy::Name => known(&row.name),
        SortBy::Ready => health.map(|health| Value::Ready(health.ready, health.desired)),
        SortBy::Status => known(status(row, "Status")?),
        // The youngest was created last.
        SortBy::Age => Some(Value::Number(-(row.created? as f64), 0)),
        SortBy::Extra(title, nth) => {
            let ix = position(row, title, *nth)?;
            let text = row.extra.cells.get(ix)?;
            let number = row.extra.columns[ix].number.then(|| text.parse().ok());
            match number.flatten().filter(|number: &f64| number.is_finite()) {
                Some(number) => {
                    let whole = text.parse().unwrap_or(number as i128);
                    Some(Value::Number(number, whole))
                }
                None => known(text),
            }
        }
    }
}

/// What is not known comes last, whatever the direction.
fn compare(a: &Option<Value>, b: &Option<Value>, descending: bool) -> Ordering {
    let (Some(a), Some(b)) = (a, b) else {
        return b.is_some().cmp(&a.is_some());
    };
    let order = a.partial_cmp(b).unwrap_or(Ordering::Equal);
    let alike = std::mem::discriminant(a) == std::mem::discriminant(b);
    if alike && descending {
        order.reverse()
    } else {
        order
    }
}

impl TableView {
    /// Words that must all match: a part of the name or namespace in any case, or
    /// `key=value` for a label that is exactly so.
    pub fn set_query(&mut self, query: &str) {
        let terms = query.split_whitespace().map(|term| {
            term.split_once('=').map_or_else(
                || Term::Text(term.to_lowercase()),
                |(key, value)| Term::Label(key.into(), value.into()),
            )
        });
        self.terms = terms.collect();
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_ref().map(|(_, status)| status.as_str())
    }

    pub fn set_status(&mut self, title: &'static str, status: Option<String>) {
        self.status = status.map(|status| (title, status));
    }

    pub fn sort(&self) -> Option<&(SortBy, bool)> {
        self.sort.as_ref()
    }

    pub fn set_sort(&mut self, sort: Option<(SortBy, bool)>) {
        self.sort = sort;
    }

    /// Smallest first, then largest first, then as the list came.
    pub fn cycle_sort(&mut self, by: SortBy) {
        self.sort = match self.sort.take() {
            Some((old, false)) if old == by => Some((by, true)),
            Some((old, true)) if old == by => None,
            _ => Some((by, false)),
        };
    }

    pub fn is_filtered(&self) -> bool {
        !self.terms.is_empty() || self.status.is_some()
    }

    pub fn clear_filters(&mut self) {
        self.terms.clear();
        self.status = None;
    }

    /// Forgets a sort by an extra column that `rows`, a complete list, no longer
    /// has or can no longer be sorted by. Rows without any extra column prove nothing: the server may just have
    /// failed to print them.
    pub fn forget_lost_column(&mut self, rows: &[Row]) {
        let Some((SortBy::Extra(title, nth), _)) = &self.sort else {
            return;
        };
        if printed_row(rows).is_some()
            && !rows.iter().any(|row| position(row, title, *nth).is_some())
        {
            self.sort = None;
        }
    }

    /// Whenever the rows or what is asked of them changed.
    pub fn rebuild(&mut self, rows: &[Row]) {
        if !self.is_filtered() && self.sort.is_none() {
            (self.order, self.len) = (None, rows.len());
            return;
        }
        let mut order = self.order.take().unwrap_or_default();
        order.clear();
        order.extend((0..rows.len()).filter(|ix| self.matches(&rows[*ix])));
        if let Some((by, descending)) = &self.sort {
            let values: Vec<_> = rows.iter().map(|row| value(row, by)).collect();
            // A column that is not there now leaves the rows as they came.
            if values.iter().any(Option::is_some) {
                order.sort_by(|a, b| {
                    let (x, y) = (&rows[*a], &rows[*b]);
                    compare(&values[*a], &values[*b], *descending)
                        .then_with(|| x.namespace.cmp(&y.namespace))
                        .then_with(|| x.name.cmp(&y.name))
                        .then_with(|| x.key().cmp(&y.key()))
                });
            }
        }
        self.len = order.len();
        self.order = Some(order);
    }

    fn matches(&self, row: &Row) -> bool {
        let says = |text: &str, part: &str| text.to_lowercase().contains(part);
        let status_fits = self
            .status
            .as_ref()
            .is_none_or(|(title, active)| status(row, title) == Some(active.as_str()));
        status_fits
            && self.terms.iter().all(|term| match term {
                Term::Text(part) => {
                    says(&row.name, part)
                        || row.namespace.as_ref().is_some_and(|name| says(name, part))
                }
                Term::Label(key, value) => {
                    row.labels.as_ref().and_then(|labels| labels.get(key)) == Some(value)
                }
            })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Where in the rows the one shown at `visible` is.
    pub fn source_index(&self, visible: usize) -> Option<usize> {
        match &self.order {
            Some(order) => order.get(visible).copied(),
            None => Some(visible).filter(|ix| *ix < self.len),
        }
    }

    /// Where the row with this [`Row::key`] is shown.
    pub fn position(&self, rows: &[Row], key: &str) -> Option<usize> {
        (0..self.len).find(|visible| {
            let row = self.source_index(*visible).and_then(|ix| rows.get(ix));
            row.is_some_and(|row| row.key() == key)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::columns::{Column, Extra};
    use crate::health::{Health, Level};

    fn row(namespace: &str, name: &str) -> Row {
        Row {
            name: name.into(),
            namespace: Some(namespace.into()),
            uid: format!("{namespace}-{name}"),
            ..Row::default()
        }
    }

    fn labelled(name: &str, labels: &[(&str, &str)]) -> Row {
        let labels = labels.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        Row {
            labels: Some(Arc::new(labels.collect())),
            ..row("ns", name)
        }
    }

    fn healthy(name: &str, ready: u32, desired: u32, status: &str) -> Row {
        Row {
            health: Some(Health {
                ready,
                desired,
                status: status.into(),
                level: Level::Neutral,
            }),
            ..row("ns", name)
        }
    }

    fn printed(name: &str, cells: &[(&str, bool, &str)]) -> Row {
        let columns = cells.iter().map(|(title, n, _)| Column::new(title, *n));
        Row {
            extra: Extra {
                columns: columns.collect(),
                cells: cells.iter().map(|(.., cell)| cell.to_string()).collect(),
            },
            ..row("ns", name)
        }
    }

    fn shown<'a>(view: &TableView, rows: &'a [Row]) -> Vec<&'a str> {
        (0..view.len())
            .map(|ix| rows[view.source_index(ix).unwrap()].name.as_str())
            .collect()
    }

    fn found<'a>(query: &str, rows: &'a [Row]) -> Vec<&'a str> {
        let mut view = TableView::default();
        view.set_query(query);
        view.rebuild(rows);
        shown(&view, rows)
    }

    /// Both ways round.
    fn sorted(by: SortBy, rows: &[Row]) -> [Vec<&str>; 2] {
        [false, true].map(|descending| {
            let mut view = TableView::default();
            view.set_sort(Some((by.clone(), descending)));
            view.rebuild(rows);
            shown(&view, rows)
        })
    }

    #[test]
    fn with_nothing_asked_the_rows_are_as_they_came() {
        let rows = [row("b", "z"), row("a", "y")];
        let mut view = TableView::default();
        view.rebuild(&rows);
        assert_eq!(shown(&view, &rows), ["z", "y"]);
        assert!(view.order.is_none(), "nothing is copied");
        assert_eq!(view.source_index(2), None);
        view.rebuild(&[]);
        assert!(view.is_empty() && view.source_index(0).is_none());
    }

    #[test]
    fn words_must_all_match_a_name_or_namespace() {
        let rows = [
            row("payments", "nginx-a"),
            row("payments", "Redis"),
            row("orders", "nginx-b"),
        ];
        assert_eq!(found("NGINX", &rows), ["nginx-a", "nginx-b"]);
        assert_eq!(found("  nginx   pay nginx ", &rows), ["nginx-a"]);
        assert_eq!(found("redis", &rows), ["Redis"]);
        assert_eq!(found("*", &rows), [""; 0]);
        assert_eq!(found(" ", &rows).len(), 3);
    }

    #[test]
    fn a_label_matches_exactly() {
        let rows = [
            labelled("a", &[("app", "web"), ("team.example.com/env", "prod")]),
            labelled("b", &[("app", "Web"), ("empty", "")]),
            row("ns", "app"),
        ];
        assert_eq!(found("app=web", &rows), ["a"]);
        assert_eq!(found("team.example.com/env=prod A app=web", &rows), ["a"]);
        assert_eq!(found("empty=", &rows), ["b"], "missing is not empty");
        assert_eq!(found("app", &rows), ["app"], "no label key");
        for none in ["App=web", "app=we", "=web", "=", "app=web=x"] {
            assert!(found(none, &rows).is_empty(), "{none}");
        }
    }

    #[test]
    fn a_status_is_ours_or_the_servers_and_adds_to_the_query() {
        let bound = [("Status", false, "Bound")];
        let rows = [
            healthy("a", 1, 1, "Running"),
            healthy("b", 0, 1, "Pending"),
            printed("c", &bound),
            printed("d", &[("Status", false, "")]),
        ];
        assert_eq!(statuses(&rows, "Status"), ["Bound", "Pending", "Running"]);
        let mut view = TableView::default();
        for (status, names) in [
            ("Running", vec!["a"]),
            ("Bound", vec!["c"]),
            ("Gone", vec![]),
        ] {
            view.set_status("Status", Some(status.into()));
            view.rebuild(&rows);
            assert_eq!(shown(&view, &rows), names);
        }
        view.set_status("Status", Some("Running".into()));
        view.set_query("b");
        view.rebuild(&rows);
        assert!(view.is_empty());
        view.clear_filters();
        view.rebuild(&rows);
        assert_eq!(view.len(), 4);
    }

    fn resource(group: &str, plural: &str) -> Resource {
        Resource {
            group: group.into(),
            version: "v1".into(),
            kind: "Event".into(),
            singular: "event".into(),
            plural: plural.into(),
            short_names: vec![],
            namespaced: true,
        }
    }

    #[test]
    fn only_events_are_filtered_by_type() {
        assert_eq!(filter_title(&resource("", "events")), "Type");
        assert_eq!(filter_title(&resource("events.k8s.io", "events")), "Type");
        for (group, plural) in [
            ("", "services"),
            ("", "secrets"),
            ("", "pods"),
            ("a.example", "events"),
        ] {
            assert_eq!(
                filter_title(&resource(group, plural)),
                "Status",
                "{group}/{plural}"
            );
        }
    }

    #[test]
    fn a_type_is_read_from_its_own_column() {
        let rows = [
            printed("s", &[("Status", false, "Normal")]),
            printed(
                "w",
                &[("Reason", false, "BackOff"), ("Type", false, "Warning")],
            ),
            printed(
                "n",
                &[("Type", false, "Normal"), ("Reason", false, "Scheduled")],
            ),
            row("ns", "bare"),
            printed("empty", &[("Type", false, "")]),
        ];
        assert_eq!(statuses(&rows, "Type"), ["Normal", "Warning"]);
        let mut view = TableView::default();
        view.set_status("Type", Some("Normal".into()));
        view.rebuild(&rows);
        assert_eq!(shown(&view, &rows), ["n"]);
        view.set_status("Type", None);
        view.rebuild(&rows);
        assert_eq!(view.len(), 5);
    }

    #[test]
    fn a_row_is_found_by_its_identity_in_every_list() {
        let rows = [row("a", "same"), row("b", "same")];
        let mut view = TableView::default();
        view.set_sort(Some((SortBy::Namespace, true)));
        view.rebuild(&rows);
        assert_eq!(view.position(&rows, "a-same"), Some(1));
        let mut again = [rows[1].clone(), rows[0].clone()];
        view.rebuild(&again);
        assert_eq!(view.source_index(1), Some(1));
        again[1].uid = "recreated".into();
        view.rebuild(&again);
        assert_eq!(view.position(&again, "a-same"), None);
    }

    #[test]
    fn numbers_sort_as_numbers_and_the_unknown_comes_last() {
        let data = |name, cell| printed(name, &[("Data", true, cell)]);
        let rows = [
            data("ten", "10"),
            data("none", ""),
            data("two", "2"),
            data("odd", "many"),
            data("nan", "NaN"),
        ];
        let by = SortBy::Extra("Data".into(), 0);
        assert_eq!(
            sorted(by, &rows),
            [
                ["two", "ten", "nan", "odd", "none"],
                ["ten", "two", "odd", "nan", "none"]
            ]
        );
    }

    /// As an `f64` both of the large ones are the same.
    #[test]
    fn large_numbers_sort_to_the_last_digit() {
        let data = |name, cell| printed(name, &[("Data", true, cell)]);
        let rows = [
            data("a", "9007199254740993"),
            data("b", "9007199254740992"),
            data("c", "-9007199254740993"),
            data("d", "-9007199254740992"),
            data("e", "1.5"),
            data("f", "1.0"),
            data("g", "1"),
        ];
        assert_eq!(
            sorted(SortBy::Extra("Data".into(), 0), &rows),
            [
                ["c", "d", "f", "g", "e", "b", "a"],
                ["a", "b", "e", "f", "g", "d", "c"]
            ]
        );
    }

    #[test]
    fn ready_and_age_sort_by_what_they_mean() {
        let mut rows = [
            healthy("a", 10, 10, "x"),
            healthy("b", 2, 3, "x"),
            healthy("c", 2, 2, "x"),
            row("ns", "d"),
        ];
        assert_eq!(
            sorted(SortBy::Ready, &rows),
            [["c", "b", "a", "d"], ["a", "b", "c", "d"]]
        );
        // 90 s, 2 h and 59 s before the hour.
        for (row, created) in rows.iter_mut().zip([7_110, 0, 7_141]) {
            row.created = Some(created);
        }
        assert_eq!(
            sorted(SortBy::Age, &rows),
            [["c", "a", "b", "d"], ["b", "a", "c", "d"]]
        );
    }

    #[test]
    fn equal_rows_keep_one_order_both_ways() {
        let mut rows = [row("b", "x"), row("a", "x"), row("a", "x"), row("a", "w")];
        rows[1].uid = "2".into();
        rows[2].uid = "1".into();
        for descending in [false, true] {
            let mut view = TableView::default();
            rows.iter_mut().for_each(|row| row.created = Some(5));
            view.set_sort(Some((SortBy::Age, descending)));
            view.rebuild(&rows);
            let order: Vec<_> = (0..4).filter_map(|ix| view.source_index(ix)).collect();
            assert_eq!(order, [3, 2, 1, 0]);
        }
    }

    #[test]
    fn a_column_is_found_again_where_a_new_list_puts_it() {
        let before = [printed("a", &[("X", false, "1"), ("X", false, "2")])];
        assert_eq!(
            extra_column(&before[0], 1),
            Some(SortBy::Extra("X".into(), 1))
        );
        let mut view = TableView::default();
        view.set_sort(extra_column(&before[0], 1).map(|by| (by, false)));
        let after = [
            printed(
                "a",
                &[("Y", false, "1"), ("X", false, "1"), ("X", false, "9")],
            ),
            printed(
                "b",
                &[("Y", false, "2"), ("X", false, "2"), ("X", false, "3")],
            ),
        ];
        view.rebuild(&after);
        assert_eq!(shown(&view, &after), ["b", "a"]);
    }

    #[test]
    fn a_sort_is_forgotten_only_when_its_column_is_surely_gone() {
        let with = [
            printed("b", &[("X", false, "1")]),
            printed("a", &[("X", false, "2")]),
        ];
        let bare = [row("ns", "b"), row("ns", "a")];
        let other = [printed("a", &[("Y", false, "1")])];
        let mut view = TableView::default();
        view.set_sort(Some((SortBy::Extra("X".into(), 0), true)));
        for kept in [&with[..], &bare, &[]] {
            view.forget_lost_column(kept);
            assert!(view.sort().is_some());
        }
        view.rebuild(&bare);
        assert_eq!(shown(&view, &bare), ["b", "a"], "as they came meanwhile");
        view.rebuild(&with);
        assert_eq!(shown(&view, &with), ["a", "b"]);
        view.forget_lost_column(&other);
        assert_eq!(view.sort(), None);
    }

    /// A new version of its kind may make a time of what was text.
    #[test]
    fn a_sort_ends_when_its_column_can_no_longer_be_sorted_by() {
        let mut view = TableView::default();
        view.set_sort(Some((SortBy::Extra("Since".into(), 0), false)));
        let mut rows = [
            printed("b", &[("Since", false, "9s")]),
            printed("a", &[("Since", false, "10m")]),
        ];
        view.forget_lost_column(&rows);
        view.rebuild(&rows);
        assert_eq!(shown(&view, &rows), ["a", "b"]);
        for row in &mut rows {
            let mut column = Column::new("Since", false);
            column.sortable = false;
            row.extra.columns = [column].into();
        }
        // A list that is not complete forgets nothing, and must not sort by it either.
        view.rebuild(&rows);
        assert_eq!(shown(&view, &rows), ["b", "a"]);
        view.forget_lost_column(&rows);
        assert_eq!(view.sort(), None);
    }

    #[test]
    fn a_heading_goes_round_three_ways() {
        let mut view = TableView::default();
        let mut next = |by: SortBy| {
            view.cycle_sort(by);
            view.sort().cloned()
        };
        assert_eq!(next(SortBy::Name), Some((SortBy::Name, false)));
        assert_eq!(next(SortBy::Name), Some((SortBy::Name, true)));
        assert_eq!(next(SortBy::Name), None);
        next(SortBy::Name);
        assert_eq!(next(SortBy::Age), Some((SortBy::Age, false)));
    }

    /// Text would put `10m` before `9s`, and `10Gi` before `9Gi`.
    #[test]
    fn times_and_sizes_that_come_as_text_do_not_sort() {
        for title in ["Last Seen", "Duration", "Last Schedule", "Capacity"] {
            let row = printed("a", &[(title, false, "9")]);
            assert_eq!(extra_column(&row, 0), None, "{title}");
        }
    }
}
