//! Turning kube's watcher events into the snapshots the session wants.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ::kube::runtime::watcher::{Error, Event};
use futures::{Stream, StreamExt};
use kybernetra::session::{Failure, Row, WatchUpdate};

use crate::Timed;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::status::RowSource;
use super::{classify, classify_status, is_auth_failure, plain_reason};

/// The current rows of one watched kind. Keyed by uid, falling back to
/// `namespace/name` when an object has none.
#[derive(Default)]
pub struct Rows {
    live: BTreeMap<String, Row>,
    /// Built during a (re)list and swapped in by `InitDone`, so a relist
    /// never shows a half-filled table.
    pending: Option<BTreeMap<String, Row>>,
}

fn entry<K: RowSource>(object: &K) -> (String, Row) {
    let meta = object.metadata();
    let name = meta.name.clone().unwrap_or_default();
    let namespace = meta.namespace.clone();
    let row = Row {
        name,
        namespace,
        uid: meta.uid.clone().unwrap_or_default(),
        created: meta
            .creation_timestamp
            .as_ref()
            .map(|time| time.0.as_second()),
        health: object.health(),
        extra: object.extra(),
        labels: meta.labels.clone().filter(|l| !l.is_empty()).map(Arc::new),
    };
    (row.key().into_owned(), row)
}

impl Rows {
    /// Applies one event. Returns the new snapshot when the visible rows changed.
    pub fn fold<K: RowSource>(&mut self, event: Event<K>) -> Option<Vec<Row>> {
        self.apply(event).then(|| self.snapshot())
    }

    /// Applies one event, and says whether the visible rows changed.
    fn apply<K: RowSource>(&mut self, event: Event<K>) -> bool {
        match event {
            Event::Init => {
                self.pending = Some(BTreeMap::new());
                false
            }
            Event::InitApply(object) => {
                let (key, row) = entry(&object);
                self.pending.get_or_insert_default().insert(key, row);
                false
            }
            Event::InitDone => {
                if let Some(pending) = self.pending.take() {
                    self.live = pending;
                }
                true
            }
            Event::Apply(object) => {
                let (key, row) = entry(&object);
                // Most updates change nothing a row shows.
                let target = self.pending.as_ref().unwrap_or(&self.live);
                if target.get(&key) == Some(&row) {
                    return false;
                }
                self.change(|rows| {
                    // An Apply may replace a UID or switch between a UID and the display key.
                    if !row.name.is_empty() {
                        rows.retain(|_, old| {
                            old.name != row.name || old.namespace != row.namespace
                        });
                    }
                    rows.insert(key, row);
                })
            }
            Event::Delete(object) => {
                let (key, _) = entry(&object);
                self.change(|rows| {
                    rows.remove(&key);
                })
            }
        }
    }

    /// Edits the list being built, or the live one.
    fn change(&mut self, edit: impl FnOnce(&mut BTreeMap<String, Row>)) -> bool {
        match &mut self.pending {
            Some(pending) => {
                edit(pending);
                false
            }
            None => {
                edit(&mut self.live);
                true
            }
        }
    }

    fn snapshot(&self) -> Vec<Row> {
        let mut rows: Vec<_> = self.live.values().cloned().collect();
        rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
        rows
    }
}

/// Like [`classify`] for a watcher error, with the same allow-list. Three
/// differences: a 404 means the server no longer serves the kind, a client
/// error that no retry can fix (400, 405, 406, 422 …) ends the watch, and a
/// credential refresh that failed may work on the next attempt, so only a real
/// HTTP 401 is `Unauthorized` here. Once the list is read, what is refused is
/// the watch, and the text says so.
pub fn classify_watch(err: &Error, action: &str) -> Failure {
    let watching = format!("watch {}", action.strip_prefix("list ").unwrap_or(action));
    match err {
        Error::InitialListFailed(e) => classify_kube(e, action),
        Error::WatchStartFailed(e) | Error::WatchFailed(e) => classify_kube(e, &watching),
        Error::WatchError(status) => classify_api(status, &watching),
        Error::NoResourceVersion => Failure::Disconnected("no resource version".into()),
    }
}

fn classify_kube(e: &::kube::Error, action: &str) -> Failure {
    match e {
        ::kube::Error::Api(status) => classify_api(status, action),
        e if is_auth_failure(e) => Failure::Disconnected(REFRESH_TEXT.into()),
        _ => classify(e, action),
    }
}

fn classify_api(status: &::kube::core::Status, action: &str) -> Failure {
    match status.code {
        404 => unavailable(),
        code if is_permanent_client_error(code) => {
            Failure::Unavailable(match plain_reason(&status.reason) {
                Some(reason) => format!("the server refused this request (HTTP {code} {reason})"),
                None => format!("the server refused this request (HTTP {code})"),
            })
        }
        _ => classify_status(status, action),
    }
}

/// A 4xx that repeating the request cannot fix. 401 and 403 have their own
/// failures; 408 and 429 are asked to be retried; 410 is a relist.
fn is_permanent_client_error(code: u16) -> bool {
    (400..500).contains(&code) && !matches!(code, 401 | 403 | 404 | 408 | 410 | 429)
}

const REFRESH_TEXT: &str = "credential refresh failed";

/// A credential refresh may work on a later attempt (a plugin that needs the
/// network, after the laptop wakes), but one that keeps failing, an expired SSO
/// login say, needs the user. After this many failures in a row, about 3.5
/// minutes of backoff, the watch ends as unauthorized. It is finite because
/// some plugins open a browser on every run.
const MAX_REFRESH_FAILURES: u32 = 12;

fn is_refresh_failure(err: &Error) -> bool {
    matches!(
        err,
        Error::InitialListFailed(e) | Error::WatchStartFailed(e) | Error::WatchFailed(e)
            if is_auth_failure(e)
    )
}

/// The server asking for a fresh list, however the watcher reports it.
fn is_gone(err: &Error) -> bool {
    match err {
        Error::WatchError(status) => status.code == 410,
        Error::InitialListFailed(e) | Error::WatchStartFailed(e) | Error::WatchFailed(e) => {
            matches!(e, ::kube::Error::Api(status) if status.code == 410)
        }
        Error::NoResourceVersion => false,
    }
}

fn unavailable() -> Failure {
    Failure::Unavailable("the server no longer serves this resource kind".into())
}

/// The update for a watcher's error. A 410 is the server asking for a fresh
/// list, which the watcher does by itself: it is not a disconnect to show.
pub fn update_for(err: &Error, action: &str) -> Option<WatchUpdate> {
    if is_gone(err) {
        return None;
    }
    Some(match classify_watch(err, action) {
        // Only a refused list takes the rows with it.
        Failure::Forbidden(reason) if !matches!(err, Error::InitialListFailed(_)) => {
            WatchUpdate::WatchDenied(reason)
        }
        failure => WatchUpdate::Failed(failure),
    })
}

/// The first wait before a failed watch starts over; it doubles up to
/// [`MAX_RESTART_DELAY`] and goes back once a watch has worked: it delivered
/// an event, or ran for [`HEALTHY_WATCH`]. A good list alone does not count,
/// or a server that refuses only the watch would be listed again every second.
pub const RESTART_DELAY: Duration = Duration::from_secs(1);
const MAX_RESTART_DELAY: Duration = Duration::from_secs(30);
/// A watch that ran this long before a 410 was working, even if the namespace
/// was quiet and sent no event.
const HEALTHY_WATCH: Duration = Duration::from_secs(10);
/// The longest a list may go without progress before it starts over. It covers
/// one page and the credential refresh before it (a plugin gets 30 s), so a
/// large paged list is not cut off. The watch that follows has kube-runtime's own
/// idle limit instead: the server's watch timeout plus 5 s, 295 s by default.
pub(super) const LIST_TIMEOUT: Duration = Duration::from_secs(40);
/// Changes that come sooner after the last snapshot than this wait for the next:
/// each one copies every row, here and again on the UI thread.
pub const SHOW_EVERY: Duration = Duration::from_millis(100);
const LIST_TIMEOUT_TEXT: &str = "request timed out";

/// The updates of a watch that starts over after any error. kube-runtime
/// resumes a broken watch from its last resource version and says nothing when
/// that works, so a quiet namespace would show "reconnecting" for good. A
/// fresh list ends in a snapshot, which is what clears the banner. A 410 is
/// the server asking for that list, so it restarts at once.
///
/// `make` builds a new watcher stream for each (re)start.
pub fn restarting<S, K>(
    make: impl Fn() -> S + Send + Sync + 'static,
    action: String,
    first_delay: Duration,
) -> impl Stream<Item = WatchUpdate> + Send
where
    K: RowSource,
    S: Stream<Item = Result<Event<K>, Error>> + Unpin + Send + 'static,
{
    struct State<S> {
        inner: Option<S>,
        rows: Rows,
        /// `Some` when the next start must wait this long first.
        wait: Option<Duration>,
        next_wait: Duration,
        /// Failed credential refreshes in a row.
        refresh_failures: u32,
        /// 410s in a row, none after a healthy stretch of watching.
        gone_streak: u32,
        /// When the running watch finished its list; `None` while listing.
        listed_at: Option<Instant>,
        /// When rows that have changed since the last snapshot are to be shown.
        show_at: Option<Instant>,
        shown_at: Option<Instant>,
        /// Comes after the snapshot that had to go first.
        failure: Option<WatchUpdate>,
    }
    let state = State {
        inner: None,
        rows: Rows::default(),
        wait: None,
        next_wait: first_delay,
        refresh_failures: 0,
        gone_streak: 0,
        listed_at: None,
        show_at: None,
        shown_at: None,
        failure: None,
    };
    let (make, action) = (std::sync::Arc::new(make), std::sync::Arc::new(action));
    futures::stream::unfold(state, move |mut st| {
        let (make, action) = (make.clone(), action.clone());
        async move {
            loop {
                // Asked before the next event, or a busy watch would never get here.
                if st.show_at.is_some_and(|at| at <= Instant::now()) {
                    st.show_at = None;
                    st.shown_at = Some(Instant::now());
                    return Some((WatchUpdate::Snapshot(st.rows.snapshot()), st));
                }
                if let Some(failure) = st.failure.take() {
                    return Some((failure, st));
                }
                let mut inner = match st.inner.take() {
                    Some(inner) => inner,
                    None => {
                        if let Some(wait) = st.wait.take() {
                            tokio::time::sleep(wait).await;
                        }
                        st.rows = Rows::default();
                        st.listed_at = None;
                        make()
                    }
                };
                let next = match (st.listed_at, st.show_at) {
                    (Some(_), None) => Ok(inner.next().await),
                    (Some(_), Some(at)) => {
                        let Ok(next) = tokio::time::timeout_at(at, inner.next()).await else {
                            st.inner = Some(inner);
                            continue; // nothing more came: show what there is
                        };
                        Ok(next)
                    }
                    (None, _) => tokio::time::timeout(LIST_TIMEOUT, inner.next()).await,
                };
                let item = match next {
                    Ok(Some(item)) => item,
                    Ok(None) => {
                        st.wait = Some(st.next_wait);
                        st.show_at = st.show_at.map(|_| Instant::now());
                        continue; // the watcher ended: start over
                    }
                    Err(_) => {
                        // Dropping `inner` cancels the request that hangs.
                        st.wait = Some(st.next_wait);
                        st.next_wait = (st.next_wait * 2).min(MAX_RESTART_DELAY);
                        st.gone_streak = 0;
                        let failure = Failure::Disconnected(LIST_TIMEOUT_TEXT.into());
                        return Some((WatchUpdate::Failed(failure), st));
                    }
                };
                let gone = item.as_ref().err().is_some_and(is_gone);
                let failed = item.is_err();
                let listing = matches!(&item, Err(Error::InitialListFailed(_)));
                match &item {
                    // Every (re)start yields this before anything is asked.
                    Ok(Event::Init) => {}
                    Err(err) if is_refresh_failure(err) => st.refresh_failures += 1,
                    _ => st.refresh_failures = 0,
                }
                // A list that is refused again and again would show nothing at all.
                let refused_list = (gone && listing && st.gone_streak > 0)
                    .then(|| item.as_ref().err().map(|e| classify_watch(e, &action)))
                    .flatten();
                // A watch that delivered an event or ran a while was healthy:
                // its end is routine, such as the server's 410 expiry.
                let ran_a_while = st.listed_at.is_some_and(|at| at.elapsed() >= HEALTHY_WATCH);
                if matches!(&item, Ok(Event::Apply(_) | Event::Delete(_)))
                    || (failed && ran_a_while)
                {
                    st.gone_streak = 0;
                    st.next_wait = first_delay;
                }
                if matches!(item, Ok(Event::InitDone)) {
                    st.listed_at = Some(Instant::now());
                }
                let mut update = match item {
                    Ok(event) => {
                        // A list is shown at once, and so is the first change in a while.
                        let listed = matches!(event, Event::InitDone);
                        if st.rows.apply(event) && st.show_at.is_none() {
                            let soonest = st.shown_at.filter(|_| !listed);
                            let soonest = soonest.map(|at| at + SHOW_EVERY);
                            st.show_at = Some(soonest.unwrap_or_else(Instant::now));
                        }
                        None
                    }
                    Err(err) => {
                        st.show_at = st.show_at.map(|_| Instant::now());
                        update_for(&err, &action).or_else(|| refused_list.map(WatchUpdate::Failed))
                    }
                };
                if st.refresh_failures >= MAX_REFRESH_FAILURES {
                    update = Some(WatchUpdate::Failed(Failure::Unauthorized(
                        super::UNAUTHORIZED_TEXT.into(),
                    )));
                }
                if failed {
                    st.gone_streak = if gone { st.gone_streak + 1 } else { 0 };
                    // The first 410 relists at once. Another before any watch
                    // event is a server that keeps refusing, so it backs off.
                    let at_once = gone && st.gone_streak == 1;
                    st.wait = (!at_once).then_some(st.next_wait);
                    if !at_once {
                        st.next_wait = (st.next_wait * 2).min(MAX_RESTART_DELAY);
                    }
                } else {
                    st.inner = Some(inner);
                }
                st.failure = update;
            }
        }
    })
}

/// After these the stream is over: retrying would only repeat the refusal.
fn is_terminal(update: &WatchUpdate) -> bool {
    matches!(
        update,
        WatchUpdate::WatchDenied(_)
            | WatchUpdate::Failed(
                Failure::Forbidden(_)
                    | Failure::Unauthorized(_)
                    | Failure::Config(_)
                    | Failure::Unavailable(_)
            )
    )
}

/// Notes when each list, or a change to it, came. Nothing may wait before this.
pub fn stamped(
    updates: impl Stream<Item = WatchUpdate> + Send,
    now: impl Fn() -> i64 + Send,
) -> impl Stream<Item = Timed> + Send {
    updates.map(move |update| {
        let at = matches!(update, WatchUpdate::Snapshot(_)).then(&now);
        Timed { update, at }
    })
}

/// Passes updates to `tx`, keeping at most one waiting. While the receiver is
/// busy a newer snapshot replaces the waiting snapshot or disconnect, so a slow
/// UI sees the latest state and the watch never builds a backlog. A failure
/// never replaces a waiting snapshot: that snapshot is delivered first. One without
/// new data takes over the time of the one it replaces.
///
/// A terminal failure (forbidden, unauthorized, config, unavailable) is never replaced: it
/// is delivered, reading stops, and the function returns. It also returns
/// when the receiver is dropped.
pub async fn forward_latest(
    mut updates: impl Stream<Item = Timed> + Unpin,
    tx: mpsc::Sender<Timed>,
) {
    let mut pending: Option<Timed> = None;
    let mut input_done = false;
    loop {
        if pending
            .as_ref()
            .is_some_and(|waits| is_terminal(&waits.update))
        {
            let _ = tx.send(pending.take().expect("checked above")).await;
            return;
        }
        if input_done && pending.is_none() {
            return;
        }
        tokio::select! {
            biased;
            _ = tx.closed() => return,
            permit = tx.reserve(), if pending.is_some() => match permit {
                Ok(permit) => permit.send(pending.take().expect("guarded by the branch")),
                Err(_) => return,
            },
            next = updates.next(), if !input_done => match next {
                Some(mut next) => {
                    // A failure must not overwrite rows the UI has not read: it would
                    // keep older "last known" rows. Only snapshots replace snapshots.
                    let is_rows = |timed: &Timed| matches!(timed.update, WatchUpdate::Snapshot(_));
                    if pending.as_ref().is_some_and(is_rows)
                        && !is_rows(&next)
                        && tx.send(pending.take().expect("matched above")).await.is_err()
                    {
                        return;
                    }
                    next.at = next.at.or(pending.and_then(|waited| waited.at));
                    pending = Some(next);
                }
                None => input_done = true,
            },
        }
    }
}
