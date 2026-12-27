//! Watching a kind as the server prints it, the way `kubectl get` does: its
//! columns, custom resources' too, without the objects themselves. A Secret
//! tells its type and how many values it has, never the values.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use ::kube::api::{Api, DynamicObject, ListParams, PartialObjectMeta, Request, WatchParams};
use ::kube::core::{Status, WatchEvent};
use ::kube::runtime::watcher::{self, Event, watcher};
use ::kube::{Client, Error};
use futures::StreamExt;
use futures::stream::{self, BoxStream};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kybernetra::columns::{Column, Extra};
use serde_json::Value;
use tokio::time::{Instant, timeout_at};

use super::backend::watch_config;
use super::status::RowSource;
use super::watch::LIST_TIMEOUT;

/// Without another form to fall back on, so that a server which cannot print
/// says so instead of sending whole objects.
pub(super) const AS_TABLE: &str = "application/json;as=Table;v=v1;g=meta.k8s.io";

/// The server prints "5m" when an object changes, not as time goes by, so a
/// table with such a column is read again this often.
const REPRINT_EVERY: Duration = Duration::from_secs(60);
/// The server ends a watch after 290 s; one silent for longer is dead.
const IDLE_WATCH: Duration = Duration::from_secs(295);
/// Before a watch that ended is opened again, or a server that ends each at once
/// would be asked without pause.
const REOPEN_DELAY: Duration = Duration::from_secs(1);
/// Longer cells are a paragraph, not a cell.
const LONGEST_CELL: usize = 256;

/// An object as its table row: only metadata and the printed cells. Without
/// `Debug`: an annotation may hold a copy of a Secret.
pub struct Printed {
    metadata: ObjectMeta,
    extra: Extra,
}

impl RowSource for Printed {
    fn metadata(&self) -> &ObjectMeta {
        &self.metadata
    }

    fn extra(&self) -> Extra {
        self.extra.clone()
    }
}

struct Columns {
    /// As the server sent them, to tell when they change.
    sent: Value,
    /// Where the cells of `shown` are.
    at: Vec<usize>,
    shown: Arc<[Column]>,
    tells_time: bool,
}

/// `None` when `table` is no table.
fn columns(table: &mut Value) -> Option<Columns> {
    if table["kind"] != "Table" {
        return None;
    }
    let sent = table["columnDefinitions"].take();
    let (at, shown): (Vec<_>, Vec<_>) = sent
        .as_array()?
        .iter()
        .enumerate()
        // What `kubectl get` leaves to `-o wide` has a priority.
        .filter(|(_, column)| column["priority"].as_i64().unwrap_or(0) == 0)
        .filter_map(|(at, column)| {
            let title = column["name"].as_str()?;
            // Every row has these already.
            let ours = ["Name", "Age"]
                .iter()
                .any(|t| title.eq_ignore_ascii_case(t));
            let number = matches!(column["type"].as_str(), Some("integer" | "number"));
            (!ours).then(|| (at, (Column::new(&one_line(title), number), column)))
        })
        .unzip();
    let tells_time = shown.iter().any(|(column, sent)| {
        sent["type"] == "date"
            || matches!(
                column.title.as_str(),
                "Last Seen" | "Last Schedule" | "Duration"
            )
    });
    let shown = shown.into_iter().map(|(column, _)| column).collect();
    Some(Columns {
        at,
        shown,
        tells_time,
        sent,
    })
}

fn rows(table: &mut Value, columns: &Columns) -> Vec<Printed> {
    let Value::Array(rows) = table["rows"].take() else {
        return Vec::new();
    };
    let printed = rows.into_iter().map(|mut row| Printed {
        metadata: serde_json::from_value(row["object"]["metadata"].take()).unwrap_or_default(),
        extra: Extra {
            columns: columns.shown.clone(),
            cells: columns
                .at
                .iter()
                .map(|at| cell(&row["cells"][*at]))
                .collect(),
        },
    });
    printed.collect()
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) if text == "<none>" => String::new(),
        Value::String(text) => one_line(text),
        other => one_line(&other.to_string()),
    }
}

/// The first line, as kubectl prints it, without what could upset the layout.
fn one_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    line.chars()
        .filter(|c| !c.is_control())
        .take(LONGEST_CELL)
        .collect()
}

fn version(table: &Value) -> Option<String> {
    let version = table["metadata"]["resourceVersion"].as_str()?;
    (!version.is_empty()).then(|| version.into())
}

/// Asks for a fresh list, as a server does whose history is gone.
fn read_again() -> watcher::Error {
    watcher::Error::WatchError(gone())
}

fn gone() -> Box<Status> {
    Status::failure("", "Expired").with_code(410).boxed()
}

enum Step {
    List(Option<String>),
    Listed(String),
    Watching(String, BoxStream<'static, Result<WatchEvent<Value>, Error>>),
    /// The server cannot print this kind: names and ages only.
    Plain(BoxStream<'static, Item>),
    Ended,
}

type Item = Result<Event<Printed>, watcher::Error>;

struct Watch {
    client: Client,
    metadata: Api<PartialObjectMeta<DynamicObject>>,
    ready: VecDeque<Event<Printed>>,
    columns: Option<Columns>,
    read_again_at: Option<Instant>,
    step: Step,
}

/// Lists and watches what `metadata` is of, like kube-runtime's `watcher`. It
/// ends after an error: [`super::restarting`] starts it over.
pub fn watch_table(
    client: Client,
    metadata: Api<PartialObjectMeta<DynamicObject>>,
) -> BoxStream<'static, Item> {
    let watch = Watch {
        client,
        metadata,
        ready: VecDeque::from([Event::Init]),
        columns: None,
        read_again_at: None,
        step: Step::List(None),
    };
    stream::unfold(watch, |mut watch| async move {
        let item = watch.next().await?;
        if item.is_err() {
            watch.step = Step::Ended;
        }
        Some((item, watch))
    })
    .boxed()
}

impl Watch {
    async fn next(&mut self) -> Option<Item> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Some(Ok(event));
            }
            match std::mem::replace(&mut self.step, Step::Ended) {
                Step::Ended => return None,
                Step::Plain(mut plain) => {
                    let item = plain.next().await;
                    self.step = Step::Plain(plain);
                    return item;
                }
                Step::List(from) => {
                    let first = from.is_none();
                    let page = self.page(from).await;
                    let unprinted = match &page {
                        Ok(page) => page["kind"] != "Table",
                        Err(Error::Api(status)) => status.code == 406,
                        Err(err) => matches!(err, Error::SerdeError(_)),
                    };
                    if first && unprinted {
                        let plain = watcher(self.metadata.clone(), watch_config(false));
                        self.step = Step::Plain(plain.map(|item| item.map(plainly)).boxed());
                        continue;
                    }
                    let mut page = match page {
                        Ok(_) if unprinted => {
                            let gone = Error::Api(gone());
                            return Some(Err(watcher::Error::InitialListFailed(gone)));
                        }
                        Ok(page) => page,
                        Err(err) => return Some(Err(watcher::Error::InitialListFailed(err))),
                    };
                    if let Some(columns) = columns(&mut page).filter(|_| first) {
                        self.columns = Some(columns);
                    }
                    if let Some(columns) = &self.columns {
                        let rows = rows(&mut page, columns).into_iter();
                        self.ready.extend(rows.map(Event::InitApply));
                    }
                    let next = page["metadata"]["continue"].as_str();
                    self.step = match next.filter(|next| !next.is_empty()) {
                        Some(next) => Step::List(Some(next.into())),
                        None => {
                            let Some(version) = version(&page) else {
                                return Some(Err(watcher::Error::NoResourceVersion));
                            };
                            let tells_time = self.columns.as_ref().is_some_and(|c| c.tells_time);
                            self.read_again_at = tells_time.then(|| Instant::now() + REPRINT_EVERY);
                            self.ready.push_back(Event::InitDone);
                            Step::Listed(version)
                        }
                    };
                }
                Step::Listed(version) => {
                    // The server answers at once, even when it has nothing to tell.
                    let opened = tokio::time::timeout(LIST_TIMEOUT, self.open(&version)).await;
                    let late = || Error::ReadEvents(std::io::ErrorKind::TimedOut.into());
                    match opened.unwrap_or_else(|_| Err(late())) {
                        Ok(events) => self.step = Step::Watching(version, events),
                        Err(err) => return Some(Err(watcher::Error::WatchStartFailed(err))),
                    }
                }
                Step::Watching(version, mut events) => {
                    let dead = Instant::now() + IDLE_WATCH;
                    let until = self.read_again_at.map_or(dead, |at| at.min(dead));
                    let event = match timeout_at(until, events.next()).await {
                        Ok(Some(Ok(event))) => event,
                        Ok(Some(Err(err))) => return Some(Err(watcher::Error::WatchFailed(err))),
                        Err(_) if self.read_again_at == Some(until) => {
                            return Some(Err(read_again()));
                        }
                        // Goes on from where it ended.
                        Ok(None) | Err(_) => {
                            tokio::time::sleep(REOPEN_DELAY).await;
                            self.step = Step::Listed(version);
                            continue;
                        }
                    };
                    let (mut table, deleted) = match event {
                        WatchEvent::Added(table) | WatchEvent::Modified(table) => (table, false),
                        WatchEvent::Deleted(table) => (table, true),
                        WatchEvent::Bookmark(mark) => {
                            self.step = Step::Watching(mark.metadata.resource_version, events);
                            continue;
                        }
                        WatchEvent::Error(status) => {
                            return Some(Err(watcher::Error::WatchError(status)));
                        }
                    };
                    // Printing it failed, so what changed is not known.
                    if table["kind"] != "Table" {
                        return Some(Err(read_again()));
                    }
                    let newest = self::version(&table);
                    // Later events may leave out the columns, but a changed custom
                    // resource definition brings others.
                    let sent = &table["columnDefinitions"];
                    let same = |columns: &&Columns| {
                        sent.as_array().is_none_or(Vec::is_empty) || *sent == columns.sent
                    };
                    let Some(columns) = self.columns.as_ref().filter(same) else {
                        return Some(Err(read_again()));
                    };
                    let rows = rows(&mut table, columns);
                    let newest = newest.or_else(|| rows.last()?.metadata.resource_version.clone());
                    let Some(newest) = newest else {
                        return Some(Err(watcher::Error::NoResourceVersion));
                    };
                    let event = if deleted { Event::Delete } else { Event::Apply };
                    self.ready.extend(rows.into_iter().map(event));
                    self.step = Step::Watching(newest, events);
                }
            }
        }
    }

    async fn page(&mut self, from: Option<String>) -> Result<Value, Error> {
        let params = ListParams {
            continue_token: from,
            ..ListParams::default().limit(500)
        };
        let mut request = Request::new(self.metadata.resource_url())
            .list(&params)
            .map_err(Error::BuildRequest)?;
        if let Ok(table) = AS_TABLE.parse() {
            request.headers_mut().insert("accept", table);
        }
        self.client.request(request).await
    }

    async fn open(
        &mut self,
        version: &str,
    ) -> Result<BoxStream<'static, Result<WatchEvent<Value>, Error>>, Error> {
        // The columns come with the first event of a connection only, and kube
        // drops those of a bookmark.
        let params = WatchParams::default().disable_bookmarks();
        let mut request = Request::new(self.metadata.resource_url())
            .watch(&params, version)
            .map_err(Error::BuildRequest)?;
        if let Ok(table) = AS_TABLE.parse() {
            request.headers_mut().insert("accept", table);
        }
        Ok(self.client.request_events::<Value>(request).await?.boxed())
    }
}

fn plainly(event: Event<PartialObjectMeta<DynamicObject>>) -> Event<Printed> {
    let row = |object: PartialObjectMeta<DynamicObject>| Printed {
        metadata: object.metadata,
        extra: Extra::default(),
    };
    match event {
        Event::Init => Event::Init,
        Event::InitApply(object) => Event::InitApply(row(object)),
        Event::InitDone => Event::InitDone,
        Event::Apply(object) => Event::Apply(row(object)),
        Event::Delete(object) => Event::Delete(row(object)),
    }
}
