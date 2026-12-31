//! One table from the watches of several namespaces.

use std::collections::BTreeMap;
use std::task::{Context, Poll};

use futures::StreamExt as _;
use futures::stream::{self, BoxStream};
use kybernetra::catalog::Resource;
use kybernetra::session::{Failure, LIST_ENDED, Received, Row, Trouble, WatchUpdate, Why};

use crate::{Backend, Timed, Told};

/// One of the namespaces.
struct Part {
    namespace: String,
    /// `None` once it ended.
    updates: Option<BoxStream<'static, Timed>>,
    rows: Vec<Row>,
    why: Option<Why>,
    /// It has told its rows, or why there are none.
    answered: bool,
    /// It has told its rows at least once.
    read: bool,
    /// `rows` are what the namespace holds, even when that is nothing: it was
    /// read by this watch or by the one before.
    known: bool,
    /// It was refused what was known of it, and that is not told yet.
    lost: bool,
    /// When `rows` arrived, until that is told with them.
    fresh: Option<i64>,
}

impl Part {
    fn trouble(&self) -> Option<Trouble> {
        Some(Trouble {
            namespace: self.namespace.clone(),
            why: self.why.clone()?,
            known: self.known,
        })
    }

    /// Nothing that was known of the namespace may stay.
    fn forget(&mut self) {
        self.rows = Vec::new();
        self.lost |= self.known;
        self.known = false;
        self.fresh = None;
    }

    fn apply(&mut self, Timed { update, at }: Timed) {
        self.answered = true;
        self.why = match update {
            WatchUpdate::Snapshot(rows) | WatchUpdate::Partial { rows, .. } => {
                self.rows = rows;
                self.fresh = at.or(self.fresh);
                self.read = true;
                self.known = true;
                self.lost = false;
                None
            }
            WatchUpdate::WatchDenied(_) if self.read => Some(Why::NotWatched),
            // This watch read nothing: an ordinary refusal.
            WatchUpdate::WatchDenied(reason) => {
                self.forget();
                Some(Why::Failed(Failure::Forbidden(reason)))
            }
            // One watch never tells this; only the merged one does.
            WatchUpdate::Refused(_) => return,
            WatchUpdate::Failed(failure) => {
                if !matches!(failure, Failure::Disconnected(_)) {
                    self.forget();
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
                Poll::Ready(None) => {
                    self.updates = None;
                    let down = matches!(self.why, Some(Why::Failed(Failure::Disconnected(_))));
                    if !self.answered || down {
                        self.why = Some(if self.known {
                            Why::Ended
                        } else {
                            Why::Failed(Failure::Unavailable(LIST_ENDED.into()))
                        });
                        self.answered = true;
                        changed = true;
                    }
                }
                Poll::Pending => break,
            }
        }
        changed
    }
}

/// Watches `resource` in each of `namespaces`, which are in order, as one table.
/// It is first told when each namespace has answered, so that rows still to come
/// are not taken for missing. `known` holds the rows a watch before this one
/// read, by namespace: they stand for a namespace that only disconnects or ends,
/// and a refusal of them is told at once. What changed since the last poll comes as one update:
/// a caller that waits between two keeps many namespaces from copying every row
/// for each of them. A time is told with the rows it belongs to.
pub fn watch_together(
    backend: &dyn Backend,
    resource: &Resource,
    namespaces: &[Option<&str>],
    known: BTreeMap<String, Vec<Row>>,
) -> BoxStream<'static, Told> {
    if let [namespace] = namespaces {
        let told = |Timed { update, at }| Told {
            update,
            received: at.map(|at| (String::new(), at)).into_iter().collect(),
        };
        return backend.watch_timed(resource, *namespace).map(told).boxed();
    }
    let watch = |namespace: &Option<&str>| {
        let updates = backend.watch_timed(resource, *namespace);
        (namespace.unwrap_or_default().to_owned(), updates)
    };
    merge(namespaces.iter().map(watch).collect(), known)
}

fn merge(
    watches: Vec<(String, BoxStream<'static, Timed>)>,
    mut known: BTreeMap<String, Vec<Row>>,
) -> BoxStream<'static, Told> {
    let part = |(namespace, updates)| {
        let rows = known.remove(&namespace);
        Part {
            namespace,
            updates: Some(updates),
            known: rows.is_some(),
            rows: rows.unwrap_or_default(),
            why: None,
            answered: false,
            read: false,
            lost: false,
            fresh: None,
        }
    };
    let mut parts: Vec<Part> = watches.into_iter().map(part).collect();
    let mut changed = false;
    stream::poll_fn(move |cx| {
        for part in &mut parts {
            changed |= part.poll(cx);
        }
        if parts.iter().all(|part| part.answered) {
            if changed {
                changed = false;
                let update = together(&parts);
                let fresh = |part: &mut Part| Some((part.namespace.clone(), part.fresh.take()?));
                let received = parts.iter_mut().filter_map(fresh).collect();
                return Poll::Ready(Some(Told { update, received }));
            }
        } else {
            // Rows that may not be read go before the last answer comes.
            let lost: Vec<_> = parts
                .iter_mut()
                .filter_map(|part| std::mem::take(&mut part.lost).then(|| part.trouble())?)
                .collect();
            if !lost.is_empty() {
                return Poll::Ready(Some(Told {
                    update: WatchUpdate::Refused(lost),
                    received: Received::new(),
                }));
            }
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
    let troubles: Vec<_> = parts.iter().filter_map(Part::trouble).collect();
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
    use kybernetra::session::LIST_ENDED;

    use super::*;
    use crate::mock::MockCluster;

    type Watch = UnboundedSender<Timed>;
    type Merged = BoxStream<'static, Told>;

    fn two() -> (Watch, Watch, Merged) {
        two_knowing(BTreeMap::new())
    }

    fn two_knowing(known: BTreeMap<String, Vec<Row>>) -> (Watch, Watch, Merged) {
        let (mut watches, merged) = many(&["a", "b"], known);
        let b = watches.pop().unwrap();
        (watches.pop().unwrap(), b, merged)
    }

    fn many(namespaces: &[&str], known: BTreeMap<String, Vec<Row>>) -> (Vec<Watch>, Merged) {
        let (watches, parts): (Vec<_>, Vec<_>) = namespaces
            .iter()
            .map(|namespace| {
                let (watch, updates) = unbounded();
                (watch, (namespace.to_string(), updates.boxed()))
            })
            .unzip();
        (watches, merge(parts, known))
    }

    /// One row, `{ns}1`, of each of `namespaces`.
    fn known(namespaces: &[&str]) -> BTreeMap<String, Vec<Row>> {
        let entry = |namespace: &&str| {
            let WatchUpdate::Snapshot(rows) = rows(&[&format!("{namespace}1")]) else {
                unreachable!()
            };
            (namespace.to_string(), rows)
        };
        namespaces.iter().map(entry).collect()
    }

    fn trouble(namespace: &str, why: Why, known: bool) -> Trouble {
        Trouble {
            namespace: namespace.into(),
            why,
            known,
        }
    }

    fn with_troubles(names: &[&str], troubles: Vec<Trouble>) -> Option<WatchUpdate> {
        let WatchUpdate::Snapshot(rows) = rows(names) else {
            unreachable!()
        };
        Some(WatchUpdate::Partial { rows, troubles })
    }

    fn rows(names: &[&str]) -> WatchUpdate {
        let row = |name: &&str| Row {
            name: name.to_string(),
            ..Default::default()
        };
        WatchUpdate::Snapshot(names.iter().map(row).collect())
    }

    fn send(watch: &Watch, update: WatchUpdate) {
        watch.unbounded_send(update.into()).unwrap();
    }

    fn send_at(watch: &Watch, at: i64, update: WatchUpdate) {
        let at = Some(at);
        watch.unbounded_send(Timed { update, at }).unwrap();
    }

    /// What is told now, without its times: `None` for nothing yet.
    fn told(merged: &mut Merged) -> Option<WatchUpdate> {
        merged
            .next()
            .now_or_never()
            .map(|told| told.expect("open").update)
    }

    /// What is told now, with its times as `a=1 b=2`.
    fn told_at(merged: &mut Merged) -> (WatchUpdate, String) {
        let told = merged.next().now_or_never().expect("told").expect("open");
        let times = told.received.iter();
        let times: Vec<_> = times.map(|(ns, at)| format!("{ns}={at}")).collect();
        (told.update, times.join(" "))
    }

    fn partial(names: &[&str], troubles: &[(&str, Why)]) -> Option<WatchUpdate> {
        let WatchUpdate::Snapshot(rows) = rows(names) else {
            unreachable!()
        };
        // In these tests the ones that keep their rows were read before.
        let trouble = |(namespace, why): &(&str, Why)| Trouble {
            namespace: namespace.to_string(),
            why: why.clone(),
            known: matches!(
                why,
                Why::NotWatched | Why::Ended | Why::Failed(Failure::Disconnected(_))
            ),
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

    fn down() -> Why {
        Why::Failed(Failure::Disconnected("reset".into()))
    }

    fn refused_why() -> Why {
        Why::Failed(forbidden())
    }

    fn refusal(watch: &Watch) {
        send(watch, WatchUpdate::Failed(forbidden()));
    }

    fn never_read() -> Why {
        Why::Failed(Failure::Unavailable(LIST_ENDED.into()))
    }

    #[test]
    fn known_rows_are_no_answer() {
        let (a, b, mut merged) = two_knowing(known(&["a", "b"]));
        assert_eq!(told(&mut merged), None);
        send(&a, rows(&["a2"]));
        assert_eq!(told(&mut merged), None);
        send(&b, rows(&["b2"]));
        assert_eq!(told(&mut merged), Some(rows(&["a2", "b2"])));
    }

    #[test]
    fn a_dropped_one_keeps_what_was_known_of_it() {
        let (a, b, mut merged) = two_knowing(known(&["a", "b"]));
        send(&a, rows(&["a2"]));
        let WatchUpdate::Failed(failure) = failed_down() else {
            unreachable!()
        };
        send(&b, WatchUpdate::Failed(failure));
        let expected = with_troubles(&["a2", "b1"], vec![trouble("b", down(), true)]);
        assert_eq!(told(&mut merged), expected);
    }

    fn failed_down() -> WatchUpdate {
        WatchUpdate::Failed(Failure::Disconnected("reset".into()))
    }

    #[test]
    fn known_rows_do_not_outlast_a_refusal() {
        for denied_first in [false, true] {
            let (a, b, mut merged) = two_knowing(known(&["a", "b"]));
            send(&a, rows(&["a2"]));
            if denied_first {
                send(&b, WatchUpdate::WatchDenied("no".into()));
            } else {
                refusal(&b);
            }
            let expected = with_troubles(&["a2"], vec![trouble("b", refused_why(), false)]);
            assert_eq!(told(&mut merged), expected, "denied first: {denied_first}");
        }
    }

    #[test]
    fn a_refusal_is_told_before_the_others_answer() {
        let (watches, mut merged) = many(&["a", "b", "c"], known(&["a", "b", "c"]));
        send(&watches[0], rows(&["a2"]));
        refusal(&watches[1]);
        let early = WatchUpdate::Refused(vec![trouble("b", refused_why(), false)]);
        assert_eq!(told(&mut merged), Some(early));
        assert_eq!(told(&mut merged), None, "once");
        send(&watches[2], rows(&["c2"]));
        let expected = with_troubles(&["a2", "c2"], vec![trouble("b", refused_why(), false)]);
        assert_eq!(told(&mut merged), expected);
    }

    #[test]
    fn refusals_of_one_poll_are_told_together() {
        let names: Vec<String> = (0..10).map(|ix| format!("n{ix}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let (watches, mut merged) = many(&names, known(&names));
        for watch in &watches[1..] {
            refusal(watch);
        }
        let lost = names[1..]
            .iter()
            .map(|namespace| trouble(namespace, refused_why(), false))
            .collect();
        assert_eq!(told(&mut merged), Some(WatchUpdate::Refused(lost)));
        assert_eq!(told(&mut merged), None, "once");
        refusal(&watches[0]);
        let failed = Failure::Forbidden(format!("cannot read this kind in {}", names.join(", ")));
        assert_eq!(told(&mut merged), Some(WatchUpdate::Failed(failed)));

        // The refusal that completes the answers is told by the table alone.
        let (a, b, mut merged) = two_knowing(known(&["a", "b"]));
        send(&a, rows(&["a2"]));
        refusal(&b);
        let expected = with_troubles(&["a2"], vec![trouble("b", refused_why(), false)]);
        assert_eq!(told(&mut merged), expected);
        assert_eq!(told(&mut merged), None);
    }

    #[test]
    fn a_first_read_tells_no_refusal_early() {
        let (_a, b, mut merged) = two();
        refusal(&b);
        assert_eq!(told(&mut merged), None);
    }

    #[test]
    fn an_empty_answer_replaces_known_rows() {
        let (a, b, mut merged) = two_knowing(known(&["a", "b"]));
        send(&a, rows(&["a2"]));
        send(&b, rows(&[]));
        assert_eq!(told(&mut merged), Some(rows(&["a2"])));
    }

    #[test]
    fn one_that_ends_unanswered_does_not_hold_up_the_other() {
        let (a, b, mut merged) = two_knowing(known(&["a", "b"]));
        drop(b);
        send(&a, rows(&["a2"]));
        let expected = with_troubles(&["a2", "b1"], vec![trouble("b", Why::Ended, true)]);
        assert_eq!(told(&mut merged), expected);
    }

    #[test]
    fn one_read_as_empty_is_not_one_never_read() {
        let empty_b = || {
            let mut known = known(&["a"]);
            known.insert("b".into(), Vec::new());
            known
        };
        for (known_b, why) in [(true, Why::Ended), (false, never_read())] {
            let seeded = if known_b { empty_b() } else { known(&["a"]) };
            let (a, b, mut merged) = two_knowing(seeded);
            drop(b);
            send(&a, rows(&["a2"]));
            let expected = with_troubles(&["a2"], vec![trouble("b", why, known_b)]);
            assert_eq!(told(&mut merged), expected, "ended, known: {known_b}");
        }
        for known_b in [true, false] {
            let seeded = if known_b { empty_b() } else { known(&["a"]) };
            let (a, b, mut merged) = two_knowing(seeded);
            send(&a, rows(&["a2"]));
            send(&b, failed_down());
            let expected = with_troubles(&["a2"], vec![trouble("b", down(), known_b)]);
            assert_eq!(told(&mut merged), expected, "down, known: {known_b}");
        }
        let (a, b, mut merged) = two();
        send(&a, rows(&["a2"]));
        send(&b, rows(&[]));
        send(&b, failed_down());
        drop(b);
        let expected = with_troubles(&["a2"], vec![trouble("b", Why::Ended, true)]);
        assert_eq!(told(&mut merged), expected);
    }

    #[test]
    fn one_that_ends_while_down_is_not_reconnecting() {
        let (a, b, mut merged) = two_knowing(known(&["a", "b"]));
        send(&a, rows(&["a2"]));
        send(&b, failed_down());
        told(&mut merged);
        drop(b);
        let expected = with_troubles(&["a2", "b1"], vec![trouble("b", Why::Ended, true)]);
        assert_eq!(told(&mut merged), expected);
    }

    #[test]
    fn each_namespace_has_the_time_of_its_own_list() {
        let (a, b, mut merged) = two();
        send_at(&a, 100, rows(&["a1"]));
        send_at(&b, 200, rows(&["b1"]));
        let both = (rows(&["a1", "b1"]), "a=100 b=200".into());
        assert_eq!(told_at(&mut merged), both);
        send_at(&b, 300, rows(&["b2"]));
        let one = (rows(&["a1", "b2"]), "b=300".into());
        assert_eq!(told_at(&mut merged), one);
        send(&b, rows(&["b3"]));
        let none = (rows(&["a1", "b3"]), "".into());
        assert_eq!(told_at(&mut merged), none, "no new data, no time");
        // The rows of both came since the last poll, and only the first were new.
        send_at(&b, 400, rows(&["b4"]));
        send(&b, rows(&["b5"]));
        let kept = (rows(&["a1", "b5"]), "b=400".into());
        assert_eq!(told_at(&mut merged), kept);
    }

    #[test]
    fn an_empty_list_has_a_time_and_an_error_has_none() {
        type Trouble = fn(Watch);
        let troubles: [Trouble; 3] = [
            |b| send(&b, failed_down()),
            |b| send(&b, WatchUpdate::WatchDenied("no".into())),
            |b| {
                send(&b, failed_down());
                drop(b);
            },
        ];
        for trouble in troubles {
            let (a, b, mut merged) = two();
            send_at(&a, 50, rows(&["a1"]));
            send_at(&b, 100, rows(&[]));
            let empty = (rows(&["a1"]), "a=50 b=100".into());
            assert_eq!(told_at(&mut merged), empty);
            trouble(b);
            let (update, times) = told_at(&mut merged);
            assert!(matches!(update, WatchUpdate::Partial { .. }), "{update:?}");
            assert_eq!(times, "");
        }
    }

    #[test]
    fn a_list_that_drops_in_the_same_poll_keeps_its_time() {
        for (after, why, known, times) in [
            (failed_down(), down(), true, "a=50 b=100"),
            (
                WatchUpdate::Failed(forbidden()),
                refused_why(),
                false,
                "a=50",
            ),
        ] {
            let (a, b, mut merged) = two();
            send_at(&a, 50, rows(&["a1"]));
            send_at(&b, 100, rows(&[]));
            send(&b, after);
            let expected = with_troubles(&["a1"], vec![trouble("b", why, known)]);
            assert_eq!(told_at(&mut merged), (expected.unwrap(), times.into()));
        }
    }

    #[test]
    fn times_wait_for_the_rows_they_belong_to() {
        let (watches, mut merged) = many(&["a", "b", "c"], known(&["a", "b", "c"]));
        send_at(&watches[0], 100, rows(&["a2"]));
        refusal(&watches[1]);
        let (update, times) = told_at(&mut merged);
        assert!(matches!(update, WatchUpdate::Refused(_)), "{update:?}");
        assert_eq!(times, "");
        send_at(&watches[2], 200, rows(&["c2"]));
        let expected = with_troubles(&["a2", "c2"], vec![trouble("b", refused_why(), false)]);
        let expected = (expected.unwrap(), "a=100 c=200".into());
        assert_eq!(told_at(&mut merged), expected);
    }

    #[test]
    fn one_watch_is_timed_too() {
        let mut kind = Resource {
            group: "apps".into(),
            version: "v1".into(),
            kind: "Deployment".into(),
            singular: "deployment".into(),
            plural: "deployments".into(),
            short_names: vec![],
            namespaced: true,
        };
        for (namespace, namespaced) in [(Some("ns"), true), (None, true), (None, false)] {
            kind.namespaced = namespaced;
            let cluster = MockCluster::new(vec![kind.clone()]);
            cluster.set_clock(100);
            let mut merged = watch_together(&cluster, &kind, &[namespace], BTreeMap::new());
            assert_eq!(told_at(&mut merged), (rows(&[]), "=100".into()));
            cluster.disconnect("apps", "deployments", "reset");
            assert_eq!(told_at(&mut merged), (failed_down(), "".into()));
        }
    }

    #[test]
    fn dropping_it_closes_every_watch() {
        let (a, b, merged) = two();
        drop(merged);
        assert!(a.is_closed() && b.is_closed());
    }
}
