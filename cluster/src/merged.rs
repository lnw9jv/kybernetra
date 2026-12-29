//! One table from the watches of several namespaces.

use std::task::{Context, Poll};

use futures::StreamExt as _;
use futures::stream::{self, BoxStream};
use kybernetra::catalog::Resource;
use kybernetra::session::{Failure, Row, Trouble, WatchUpdate, Why};

use crate::Backend;

/// One of the namespaces.
struct Part {
    namespace: String,
    /// `None` once it ended.
    updates: Option<BoxStream<'static, WatchUpdate>>,
    rows: Vec<Row>,
    why: Option<Why>,
    /// It has told its rows, or why there are none.
    answered: bool,
    /// It has told its rows at least once.
    read: bool,
}

impl Part {
    fn apply(&mut self, update: WatchUpdate) {
        self.answered = true;
        self.why = match update {
            WatchUpdate::Snapshot(rows) | WatchUpdate::Partial { rows, .. } => {
                self.rows = rows;
                self.read = true;
                None
            }
            WatchUpdate::WatchDenied(_) if self.read => Some(Why::NotWatched),
            // Nothing was read: an ordinary refusal.
            WatchUpdate::WatchDenied(reason) => Some(Why::Failed(Failure::Forbidden(reason))),
            WatchUpdate::Failed(failure) => {
                if !matches!(failure, Failure::Disconnected(_)) {
                    self.rows = Vec::new();
                }
                Some(Why::Failed(failure))
            }
        };
    }

    /// Takes everything that waits, and says whether there was anything.
    fn poll(&mut self, cx: &mut Context) -> bool {
        let mut changed = false;
        while let Some(updates) = &mut self.updates {
            match updates.poll_next_unpin(cx) {
                Poll::Ready(Some(update)) => {
                    self.apply(update);
                    changed = true;
                }
                Poll::Ready(None) => self.updates = None,
                Poll::Pending => break,
            }
        }
        changed
    }
}

/// Watches `resource` in each of `namespaces`, which are in order, as one table.
/// It is first told when each namespace has answered, so that rows still to come
/// are not taken for missing. What changed since the last poll comes as one update:
/// a caller that waits between two keeps many namespaces from copying every row
/// for each of them.
pub fn watch_together(
    backend: &dyn Backend,
    resource: &Resource,
    namespaces: &[Option<&str>],
) -> BoxStream<'static, WatchUpdate> {
    if let [namespace] = namespaces {
        return backend.watch(resource, *namespace);
    }
    let watch = |namespace: &Option<&str>| {
        let updates = backend.watch(resource, *namespace);
        (namespace.unwrap_or_default().to_owned(), updates)
    };
    merge(namespaces.iter().map(watch).collect())
}

fn merge(
    watches: Vec<(String, BoxStream<'static, WatchUpdate>)>,
) -> BoxStream<'static, WatchUpdate> {
    let part = |(namespace, updates)| Part {
        namespace,
        updates: Some(updates),
        rows: Vec::new(),
        why: None,
        answered: false,
        read: false,
    };
    let mut parts: Vec<Part> = watches.into_iter().map(part).collect();
    let mut changed = false;
    stream::poll_fn(move |cx| {
        for part in &mut parts {
            changed |= part.poll(cx);
        }
        if changed && parts.iter().all(|part| part.answered) {
            changed = false;
            return Poll::Ready(Some(together(&parts)));
        }
        if parts.iter().all(|part| part.updates.is_none()) {
            return Poll::Ready(None);
        }
        Poll::Pending
    })
    .boxed()
}

fn together(parts: &[Part]) -> WatchUpdate {
    if let Some(failure) = refused(parts) {
        return WatchUpdate::Failed(failure);
    }
    let rows = parts.iter().flat_map(|part| &part.rows).cloned().collect();
    let troubles: Vec<_> = parts
        .iter()
        .filter_map(|part| {
            Some(Trouble {
                namespace: part.namespace.clone(),
                why: part.why.clone()?,
            })
        })
        .collect();
    if troubles.is_empty() {
        WatchUpdate::Snapshot(rows)
    } else {
        WatchUpdate::Partial { rows, troubles }
    }
}

/// The failure of the whole table: every namespace gave up for the same reason.
/// With different ones, each has to be told.
fn refused(parts: &[Part]) -> Option<Failure> {
    let mut failures = parts.iter().map(|part| match &part.why {
        Some(Why::Failed(failure)) if !matches!(failure, Failure::Disconnected(_)) => Some(failure),
        _ => None,
    });
    let first = failures.next()??;
    // The text of a refusal names its namespace, so two never are equal.
    let same = |other: &Failure| {
        other == first
            || matches!(
                (first, other),
                (Failure::Forbidden(_), Failure::Forbidden(_))
            )
    };
    if !failures.all(|failure| failure.is_some_and(same)) {
        return None;
    }
    let names: Vec<_> = parts.iter().map(|part| part.namespace.as_str()).collect();
    Some(match first {
        Failure::Forbidden(_) => {
            Failure::Forbidden(format!("cannot read this kind in {}", names.join(", ")))
        }
        other => other.clone(),
    })
}

#[cfg(test)]
mod tests {
    use futures::FutureExt as _;
    use futures::channel::mpsc::{UnboundedSender, unbounded};

    use super::*;

    type Watch = UnboundedSender<WatchUpdate>;

    fn two() -> (Watch, Watch, BoxStream<'static, WatchUpdate>) {
        let ((a, from_a), (b, from_b)) = (unbounded(), unbounded());
        let merged = merge(vec![
            ("a".into(), from_a.boxed()),
            ("b".into(), from_b.boxed()),
        ]);
        (a, b, merged)
    }

    fn rows(names: &[&str]) -> WatchUpdate {
        let row = |name: &&str| Row {
            name: name.to_string(),
            ..Default::default()
        };
        WatchUpdate::Snapshot(names.iter().map(row).collect())
    }

    fn send(watch: &Watch, update: WatchUpdate) {
        watch.unbounded_send(update).unwrap();
    }

    /// What is told now: `None` for nothing yet.
    fn told(merged: &mut BoxStream<'static, WatchUpdate>) -> Option<WatchUpdate> {
        merged.next().now_or_never().map(|told| told.expect("open"))
    }

    fn partial(names: &[&str], troubles: &[(&str, Why)]) -> Option<WatchUpdate> {
        let WatchUpdate::Snapshot(rows) = rows(names) else {
            unreachable!()
        };
        let trouble = |(namespace, why): &(&str, Why)| Trouble {
            namespace: namespace.to_string(),
            why: why.clone(),
        };
        let troubles = troubles.iter().map(trouble).collect();
        Some(WatchUpdate::Partial { rows, troubles })
    }

    fn forbidden() -> Failure {
        Failure::Forbidden("no".into())
    }

    #[test]
    fn nothing_is_told_before_each_has_answered_and_then_changes_come_together() {
        let (a, b, mut merged) = two();
        send(&a, rows(&["a1"]));
        assert_eq!(told(&mut merged), None);
        send(&b, rows(&["b1"]));
        assert_eq!(told(&mut merged), Some(rows(&["a1", "b1"])));
        assert_eq!(told(&mut merged), None, "nothing new");
        send(&b, rows(&["b1", "b2"]));
        send(&a, rows(&[]));
        send(&a, rows(&["a2"]));
        assert_eq!(told(&mut merged), Some(rows(&["a2", "b1", "b2"])));
        assert_eq!(told(&mut merged), None, "one update for all three");
    }

    #[test]
    fn a_dropped_one_keeps_its_rows_until_it_is_back() {
        let (a, b, mut merged) = two();
        send(&a, rows(&["a1"]));
        send(&b, rows(&["b1"]));
        told(&mut merged);
        let down = Failure::Disconnected("reset".into());
        send(&b, WatchUpdate::Failed(down.clone()));
        send(&a, rows(&["a2"]));
        let expected = partial(&["a2", "b1"], &[("b", Why::Failed(down))]);
        assert_eq!(told(&mut merged), expected);
        send(&b, rows(&["b2"]));
        assert_eq!(told(&mut merged), Some(rows(&["a2", "b2"])));
    }

    #[test]
    fn a_refused_one_leaves_the_other_and_two_are_a_failure() {
        let (a, b, mut merged) = two();
        send(&a, rows(&["a1"]));
        send(&b, WatchUpdate::Failed(forbidden()));
        drop(b);
        let refused = ("b", Why::Failed(forbidden()));
        assert_eq!(told(&mut merged), partial(&["a1"], &[refused]));
        send(&a, WatchUpdate::Failed(forbidden()));
        drop(a);
        let all = Failure::Forbidden("cannot read this kind in a, b".into());
        assert_eq!(told(&mut merged), Some(WatchUpdate::Failed(all)));
        assert_eq!(merged.next().now_or_never(), Some(None), "it ends");
    }

    #[test]
    fn two_that_gave_up_for_different_reasons_keep_their_own() {
        for other in [
            Failure::Unauthorized("token rejected".into()),
            Failure::Unavailable("gone".into()),
        ] {
            let (a, b, mut merged) = two();
            send(&a, WatchUpdate::Failed(forbidden()));
            send(&b, WatchUpdate::Failed(other.clone()));
            drop((a, b));
            let troubles = [
                ("a", Why::Failed(forbidden())),
                ("b", Why::Failed(other.clone())),
            ];
            assert_eq!(told(&mut merged), partial(&[], &troubles));
            assert_eq!(merged.next().now_or_never(), Some(None), "it ends");

            let (a, b, mut merged) = two();
            send(&a, WatchUpdate::Failed(other.clone()));
            send(&b, WatchUpdate::Failed(other.clone()));
            assert_eq!(told(&mut merged), Some(WatchUpdate::Failed(other)));
        }
    }

    #[test]
    fn rows_that_may_not_be_watched_stay_but_only_if_they_were_read() {
        let (a, b, mut merged) = two();
        send(&a, rows(&["a1"]));
        send(&a, WatchUpdate::WatchDenied("no".into()));
        send(&b, WatchUpdate::WatchDenied("no".into()));
        let troubles = [("a", Why::NotWatched), ("b", Why::Failed(forbidden()))];
        assert_eq!(told(&mut merged), partial(&["a1"], &troubles));
    }

    #[test]
    fn dropping_it_closes_every_watch() {
        let (a, b, merged) = two();
        drop(merged);
        assert!(a.is_closed() && b.is_closed());
    }
}
