//! What a row says of a Node. How many Pods it runs is not in the Node itself.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use ::kube::api::{ListParams, Request};
use ::kube::{Client, Error};
use futures::future::BoxFuture;
use futures::{FutureExt, Stream, StreamExt};
use k8s_openapi::api::core::v1::{Node, NodeStatus};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kybernetra::columns::{Column, Extra};
use kybernetra::health::{Health, Level};
use kybernetra::session::{Failure, Row, WatchUpdate};
use serde_json::Value;

use super::classify;
use super::status::{RowSource, address, titles};
use super::table::AS_TABLE;
use crate::Timed;

/// What Kubernetes itself reports of a node in trouble. An add-on's conditions
/// may mean anything.
const TROUBLES: [&str; 4] = [
    "DiskPressure",
    "MemoryPressure",
    "PIDPressure",
    "NetworkUnavailable",
];

/// Which cell the Pods are in. Until they are counted it holds only how many the
/// node takes.
const PODS: usize = 1;

impl RowSource for Node {
    fn metadata(&self) -> &ObjectMeta {
        &self.metadata
    }

    fn health(&self) -> Option<Health> {
        let conditions = self
            .status
            .iter()
            .flat_map(|s| s.conditions.iter().flatten());
        let ready = conditions.clone().find(|c| c.type_ == "Ready");
        let trouble = TROUBLES.iter().find(|kind| {
            conditions
                .clone()
                .any(|c| c.type_ == **kind && c.status == "True")
        });
        let (text, mut level) = match (ready.map(|c| c.status.as_str()), trouble) {
            (None, _) => ("Unknown", Level::Warning),
            (Some("True"), None) => ("Ready", Level::Good),
            (Some("True"), Some(trouble)) => (*trouble, Level::Warning),
            _ => ("NotReady", Level::Bad),
        };
        let cordoned = self.spec.as_ref().and_then(|spec| spec.unschedulable) == Some(true);
        if cordoned && level == Level::Good {
            level = Level::Neutral;
        }
        Some(Health {
            ready: u32::from(text == "Ready"),
            desired: 1,
            status: format!("{text}{}", if cordoned { ", cordoned" } else { "" }),
            level,
        })
    }

    fn extra(&self) -> Extra {
        static COLUMNS: LazyLock<Arc<[Column]>> = LazyLock::new(|| {
            titles([
                ("IP", false),
                ("Pods", true),
                ("Version", false),
                ("Roles", false),
            ])
        });
        let none = NodeStatus::default();
        let status = self.status.as_ref().unwrap_or(&none);
        let mut roles: Vec<&str> = self
            .metadata
            .labels
            .iter()
            .flatten()
            .filter_map(|(key, value)| match key.as_str() {
                "kubernetes.io/role" => Some(value.as_str()),
                key => key.strip_prefix("node-role.kubernetes.io/"),
            })
            .filter(|role| !role.is_empty())
            .collect();
        roles.sort_unstable();
        roles.dedup();
        let ip = status
            .addresses
            .iter()
            .flatten()
            .filter(|address| address.type_ == "InternalIP")
            .find_map(|address| self::address(&address.address));
        let version = status.node_info.as_ref().map(|info| &info.kubelet_version);
        let room = status.allocatable.as_ref().and_then(|a| a.get("pods"));
        Extra {
            columns: COLUMNS.clone(),
            cells: vec![
                ip.unwrap_or_default(),
                room.map(|room| whole(&room.0)).unwrap_or_default(),
                version.cloned().unwrap_or_default(),
                roles.join(", "),
            ],
        }
    }
}

/// A quantity of Pods in digits: the server writes 1000 as `1k`.
fn whole(quantity: &str) -> String {
    match quantity.strip_suffix('k') {
        Some(thousands) => format!("{thousands}000"),
        None => quantity.into(),
    }
}

/// How long after one count of the Pods the next begins.
pub const COUNT_EVERY: Duration = Duration::from_secs(30);
/// The longest one page of them may take.
const PAGE_TIMEOUT: Duration = Duration::from_secs(40);

type Counts = BTreeMap<String, u32>;

/// Fills in how many Pods each node of `rows` runs, asking `count` while the
/// nodes are live. A new count is no new data of the nodes, and has no time.
///
/// shortcut: polled, so a count is up to [`COUNT_EVERY`] old, or a few minutes
/// when answers are lost; watch the same
/// table if it must be live.
pub fn with_pod_counts<F>(
    rows: impl Stream<Item = Timed> + Unpin + Send,
    count: impl Fn() -> F + Send,
) -> impl Stream<Item = Timed> + Send
where
    F: Future<Output = Result<Counts, Failure>> + Send + 'static,
{
    struct State<S, C> {
        updates: S,
        count: C,
        rows: Vec<Row>,
        counts: Option<Counts>,
        /// Only while the nodes are live: a snapshot says that they are.
        asking: Option<BoxFuture<'static, Result<Counts, Failure>>>,
        refused: bool,
        /// Whether the last answer was lost.
        lost: bool,
    }
    let state = State {
        updates: rows,
        count,
        rows: Vec::new(),
        counts: None,
        asking: None,
        refused: false,
        lost: false,
    };
    futures::stream::unfold(state, |mut st| async move {
        loop {
            let mut at = None;
            tokio::select! {
                biased;
                told = st.updates.next() => match told? {
                    Timed { update: WatchUpdate::Snapshot(rows), at: came } => {
                        (st.rows, at) = (rows, came);
                        if st.asking.is_none() && !st.refused {
                            st.asking = Some((st.count)().boxed());
                        }
                    }
                    failed => {
                        (st.asking, st.counts) = (None, None);
                        (st.refused, st.lost) = (false, false);
                        return Some((failed, st));
                    }
                },
                answer = async { st.asking.as_mut().expect("guarded by the branch").await },
                    if st.asking.is_some() =>
                {
                    let before = st.counts.clone();
                    st.asking = None;
                    let lost_again = st.lost;
                    st.lost = answer.is_err();
                    match answer {
                        Ok(counts) => st.counts = Some(counts),
                        // One lost answer leaves the last count good enough.
                        Err(Failure::Disconnected(_)) if !lost_again => {}
                        Err(Failure::Disconnected(_)) => st.counts = None,
                        Err(_) => (st.counts, st.refused) = (None, true),
                    }
                    if !st.refused {
                        let next = (st.count)();
                        st.asking = Some(async move {
                            tokio::time::sleep(COUNT_EVERY).await;
                            next.await
                        }.boxed());
                    }
                    if st.counts == before {
                        continue;
                    }
                }
            }
            let mut rows = st.rows.clone();
            for row in &mut rows {
                let Some(cell) = row.extra.cells.get_mut(PODS) else {
                    continue;
                };
                let pods = |counts: &Counts| counts.get(&row.name).copied().unwrap_or(0);
                *cell = match st.counts.as_ref().map(pods) {
                    Some(pods) if cell.is_empty() => pods.to_string(),
                    Some(pods) => format!("{pods}/{cell}"),
                    None => String::new(),
                };
            }
            let update = WatchUpdate::Snapshot(rows);
            return Some((Timed { update, at }, st));
        }
    })
}

/// How many Pods that have not finished each node runs. Asks for the table that
/// `kubectl get` prints: a Pod's metadata does not say where it runs, and whole
/// Pods of every namespace are far too much to download.
pub async fn count_pods(client: Client) -> Result<Counts, Failure> {
    const ACTION: &str = "list pods";
    let unreadable = || Failure::Unavailable("the server did not answer with a table".into());
    let mut counts = Counts::new();
    let mut params = ListParams::default()
        .fields("status.phase!=Succeeded,status.phase!=Failed")
        .limit(500);
    loop {
        let mut request = Request::new("/api/v1/pods")
            .list(&params)
            .map_err(|_| unreadable())?;
        let uri = format!("{}&includeObject=None", request.uri());
        *request.uri_mut() = uri.parse().map_err(|_| unreadable())?;
        let accept = AS_TABLE.parse().map_err(|_| unreadable())?;
        request.headers_mut().insert("accept", accept);
        let page = tokio::time::timeout(PAGE_TIMEOUT, client.request::<Value>(request)).await;
        let page = match page {
            Ok(Ok(page)) => page,
            Ok(Err(Error::SerdeError(_))) => return Err(unreadable()),
            Ok(Err(err)) => return Err(classify(&err, ACTION)),
            Err(_) => return Err(Failure::Disconnected("request timed out".into())),
        };
        let columns = page["columnDefinitions"].as_array();
        let at = columns
            .and_then(|columns| columns.iter().position(|column| column["name"] == "Node"))
            .ok_or_else(unreadable)?;
        for row in page["rows"].as_array().into_iter().flatten() {
            // One that waits for a node has `<none>`, which no node is called.
            if let Some(node) = row["cells"][at].as_str() {
                *counts.entry(node.into()).or_default() += 1;
            }
        }
        match page["metadata"]["continue"].as_str() {
            Some(next) if !next.is_empty() => params.continue_token = Some(next.into()),
            _ => return Ok(counts),
        }
    }
}
