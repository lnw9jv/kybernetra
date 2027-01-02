//! The M6.0 performance baseline serves what it says, and a sample that did not get
//! all of it is void. Nothing here is timed.

#[path = "support/baseline_fixture.rs"]
mod baseline_fixture;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use baseline_fixture::data::*;
use baseline_fixture::{BaselineFixture, EVENTS, EVENTS_PER_SECOND, Fault, PAGE, group_size};
use futures::StreamExt as _;
use futures::stream::BoxStream;
use kybernetra::catalog::Resource;
use kybernetra::session::{Row, WatchUpdate};
use kybernetra::table_view::{SortBy, TableView};
use kybernetra_cluster::kube::{self, Io};
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{Backend, Connector as _, Discovery};

struct Client {
    backend: Arc<dyn Backend>,
    found: Discovery,
    io: Io,
}

impl Client {
    async fn connect(fixture: &BaselineFixture) -> Self {
        let io = Io::new().unwrap();
        let (entries, connector) = kube::from_paths(vec![fixture.kubeconfig_path()], &io)
            .expect("a readable kubeconfig")
            .expect("a context");
        assert_eq!(entries.len(), 1);
        let backend = connector
            .connect(&entries[0], Store::temp())
            .await
            .expect("connected");
        let found = backend.discover().await.expect("discovered");
        Self { backend, found, io }
    }

    fn kind(&self, plural: &str) -> Resource {
        let kinds = &mut self.found.resources.iter();
        kinds.find(|kind| kind.plural == plural).unwrap().clone()
    }

    fn pods(&self, case: BaselineCase) -> BoxStream<'static, WatchUpdate> {
        let namespace = (!case.is_all()).then_some("ns-000");
        self.backend.watch(&self.kind("pods"), namespace)
    }

    fn close(self) {
        drop(self.backend);
        self.io.shutdown();
    }
}

async fn snapshot(updates: &mut BoxStream<'static, WatchUpdate>) -> Vec<Row> {
    match tokio::time::timeout(Duration::from_secs(60), updates.next()).await {
        Ok(Some(WatchUpdate::Snapshot(rows))) => rows,
        other => panic!("no snapshot: {}", other.is_ok()),
    }
}

async fn becomes(what: &str, check: impl Fn() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

#[tokio::test]
async fn baseline_pages_and_identity() {
    for case in [BaselineCase::One, BaselineCase::All] {
        let fixture = BaselineFixture::start(case).await.unwrap();
        let client = Client::connect(&fixture).await;
        assert_eq!(client.found.resources.len(), 2);
        let mut updates = client.pods(case);
        let rows = snapshot(&mut updates).await;
        validate_pods(case, &rows).unwrap();
        assert_eq!(fixture.pages_served(), PODS / PAGE);
        let namespaces: HashSet<_> = rows.iter().map(|row| row.namespace.clone()).collect();
        let names: HashSet<_> = rows.iter().map(|row| row.name.clone()).collect();
        let expected = match case {
            BaselineCase::One => (1, PODS),
            _ => (NAMESPACES, PODS / NAMESPACES),
        };
        assert_eq!((namespaces.len(), names.len()), expected);
        for bytes in fixture.page_bytes() {
            let each = bytes / PAGE;
            assert!((6 * 1024..=10 * 1024).contains(&each), "{each} bytes a Pod");
        }
        becomes("one watch", || fixture.active_watches("pods") == 1).await;
        assert!(fixture.unexpected_routes().is_empty());

        drop(updates);
        becomes("no watch", || fixture.active_watches("pods") == 0).await;
        client.close();
    }
}

#[tokio::test]
async fn baseline_refuses_what_a_case_does_not_ask() {
    let fixture = BaselineFixture::start(BaselineCase::All).await.unwrap();
    let client = Client::connect(&fixture).await;
    let first = client.pods(BaselineCase::One).next().await;
    assert!(matches!(first, Some(WatchUpdate::Failed(_))), "namespaced");
    assert_eq!(fixture.unexpected_routes().len(), 1);
    client.close();

    let config = std::fs::read_to_string(fixture.kubeconfig_path()).unwrap();
    let server = config
        .split("http://")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    for (query, code) in [
        ("limit=100&continue=not-a-token", "400"),
        ("limit=500", "400"),
        ("watch=true&resourceVersion=1", "410"),
        ("limit=100", "200"),
    ] {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut stream = tokio::net::TcpStream::connect(server).await.unwrap();
        let request = format!("GET /api/v1/pods?{query} HTTP/1.1\r\nhost: x\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = [0; 12];
        stream.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, format!("HTTP/1.1 {code}").as_bytes(), "{query}");
    }
}

/// What is typed and sorted by in the varied cases tells the Pods apart, and the
/// client reads it: label, status, namespace and age, each on its own.
#[tokio::test]
async fn baseline_varied_pods_can_be_told_apart() {
    for case in [BaselineCase::OneVaried, BaselineCase::AllVaried] {
        let fixture = BaselineFixture::start(case).await.unwrap();
        let client = Client::connect(&fixture).await;
        let mut updates = client.pods(case);
        let rows = snapshot(&mut updates).await;
        validate_pods(case, &rows).unwrap();
        let shown = |view: &mut TableView| {
            view.rebuild(&rows);
            let uid = |at| rows[view.source_index(at).unwrap()].uid.clone();
            (0..view.len()).map(uid).collect::<Vec<_>>()
        };
        let mut counts = Vec::new();
        for by_age in [false, true] {
            let mut view = TableView::default();
            view.set_sort(by_age.then_some((SortBy::Age, false)));
            for len in 0..=QUERY.len() {
                view.set_query(&QUERY[..len]);
                let wanted = found(case, &QUERY[..len], by_age);
                assert!(shown(&mut view) == wanted, "{:?}", &QUERY[..len]);
                counts.push(wanted.len());
            }
        }
        let few = if case.is_all() { NAMESPACES } else { 1 };
        let [all, most, some, .., few_left, none] = counts[..=QUERY.len()] else {
            panic!("a longer query");
        };
        assert_eq!((all, some, few_left, none), (PODS, 1_000, few, 0));
        assert!((some..all).contains(&most) && most > some);

        let mut view = TableView::default();
        view.set_query("app.example.invalid/label-0=value-of-label-3");
        let wanted: Vec<_> = (3..PODS)
            .step_by(8)
            .map(|ix| pod_identity(case, ix).2)
            .collect();
        assert!(shown(&mut view) == wanted, "label");
        view.set_query("ns-007");
        let in_one = if case.is_all() { PODS / NAMESPACES } else { 0 };
        assert_eq!(shown(&mut view).len(), in_one, "namespace");
        view.set_query("");
        view.set_status("Status", Some("CrashLoopBackOff".into()));
        let wanted: Vec<_> = (3..PODS)
            .step_by(10)
            .map(|ix| pod_identity(case, ix).2)
            .collect();
        assert!(shown(&mut view) == wanted, "status");
        drop(updates);
        client.close();
    }
}

/// A sample with a missing page or a repeated UID looks almost right.
#[tokio::test]
async fn baseline_rejects_a_missing_page_and_a_repeated_uid() {
    let case = BaselineCase::One;
    for (fault, why) in [
        (Fault::MissingPage, "9900 rows instead of 10000"),
        (Fault::RepeatedUid, "9999 rows instead of 10000"), // one replaced the other
    ] {
        let fixture = BaselineFixture::start_with(case, fault).await.unwrap();
        let client = Client::connect(&fixture).await;
        let rows = snapshot(&mut client.pods(case)).await;
        assert_eq!(validate_pods(case, &rows), Err(why.into()));
        client.close();
    }
    // With the right count, too.
    let row = |ix| {
        let (namespace, name, uid) = pod_identity(case, ix);
        Row {
            namespace: Some(namespace),
            name,
            uid,
            ..Default::default()
        }
    };
    let mut rows: Vec<_> = (0..PODS).map(row).collect();
    assert_eq!(validate_pods(case, &rows), Ok(()));
    rows[7].uid = rows[6].uid.clone();
    assert_eq!(
        validate_pods(case, &rows),
        Err("only 9999 distinct UIDs".into())
    );
    rows[7] = row(PODS);
    assert!(
        validate_pods(case, &rows)
            .unwrap_err()
            .starts_with("row 7 ")
    );
}

#[tokio::test]
async fn baseline_renewed_pods_come_only_with_a_new_list() {
    let case = BaselineCase::Refresh;
    let fixture = BaselineFixture::start(case).await.unwrap();
    let client = Client::connect(&fixture).await;
    let mut updates = client.pods(case);
    validate_pods(case, &snapshot(&mut updates).await).unwrap();
    becomes("a watch", || fixture.active_watches("pods") == 1).await;
    let served = || {
        let requests: usize = fixture.requests().values().sum();
        (fixture.pages_served(), requests)
    };
    let (pages, requests) = served();

    fixture.renew(1).unwrap();
    let told = tokio::time::timeout(Duration::from_millis(500), updates.next()).await;
    assert!(told.is_err(), "the open watch told of it");
    drop(updates);
    becomes("no watch", || fixture.active_watches("pods") == 0).await;
    let mut updates = client.pods(case);
    let rows = snapshot(&mut updates).await;
    validate_pods(case, &rows).unwrap();
    let health = rows[0].health.as_ref().unwrap();
    assert_eq!(health.status, refreshed_status(case, 1).unwrap());
    becomes("a watch again", || fixture.active_watches("pods") == 1).await;
    // The pages and one watch, so no discovery.
    assert_eq!(served(), (pages + 100, requests + 101));
    assert!(fixture.unexpected_routes().is_empty());
    drop(updates);
    client.close();
}

#[tokio::test]
async fn baseline_renews_only_the_rounds_of_a_refresh() {
    let refresh = BaselineFixture::start(BaselineCase::Refresh).await.unwrap();
    for (round, there_is) in [(0, false), (1, true), (25, true), (26, false)] {
        assert_eq!(refresh.renew(round).is_ok(), there_is, "round {round}");
    }
    for case in [BaselineCase::One, BaselineCase::Discovery] {
        let other = BaselineFixture::start(case).await.unwrap();
        assert!(other.renew(1).is_err(), "{case:?}");
    }
}

#[tokio::test]
async fn baseline_discovery() {
    let sizes: Vec<_> = (0..GROUPS).map(group_size).collect();
    let of = |size| sizes.iter().filter(|s| **s == size).count();
    assert_eq!((of(10), of(9)), (48, 2));

    let fixture = BaselineFixture::start(BaselineCase::Discovery)
        .await
        .unwrap();
    let client = Client::connect(&fixture).await;
    let found = &client.found;
    validate_kinds(&found.resources, found.skipped).unwrap();
    let requests = fixture.requests();
    // `/api`, `/api/v1`, `/apis`, `apps/v1` and one for each group.
    assert_eq!(requests.len(), 4 + GROUPS);
    assert!(requests.values().all(|count| *count == 1), "{requests:?}");
    assert!(fixture.unexpected_routes().is_empty());

    let mut skipped = found.skipped;
    skipped.unavailable = 1;
    assert!(validate_kinds(&found.resources, skipped).is_err());
    assert!(validate_kinds(&found.resources[1..], found.skipped).is_err());
    let mut twice = found.resources.clone();
    twice[3] = twice[2].clone();
    assert!(validate_kinds(&twice, found.skipped).is_err());
    client.close();
}

#[tokio::test]
async fn baseline_churn() {
    let case = BaselineCase::One;
    let fixture = BaselineFixture::start(case).await.unwrap();
    assert!(fixture.run_churn().await.failed.is_some(), "nobody watches");

    let client = Client::connect(&fixture).await;
    let mut updates = client.pods(case);
    let before = snapshot(&mut updates).await;
    assert!(!churn_is_over(&before));
    becomes("one watch", || fixture.active_watches("pods") == 1).await;
    let seen = async {
        let mut snapshots = 0;
        loop {
            let rows = snapshot(&mut updates).await;
            snapshots += 1;
            if churn_is_over(&rows) {
                break (rows, snapshots);
            }
        }
    };
    let (churn, (rows, snapshots)) = tokio::join!(fixture.run_churn(), seen);
    assert_eq!((churn.sent, churn.done, churn.failed), (EVENTS, true, None));
    // Never sooner than the schedule; how much later is for the runner to judge.
    let planned = Duration::from_secs(1) * (EVENTS as u32 - 1) / EVENTS_PER_SECOND;
    assert!(churn.elapsed >= planned, "{:?}", churn.elapsed);
    assert!(snapshots > 1 && snapshots <= EVENTS, "{snapshots}");
    validate_pods(case, &rows).unwrap();
    assert!(
        rows[..CHURNED]
            .iter()
            .zip(&before)
            .all(|(now, was)| now != was)
    );
    assert_eq!(rows[CHURNED..], before[CHURNED..]);
    assert_eq!(fixture.active_watches("pods"), 1, "it stays open");

    // A new list agrees with what the watch told.
    drop(updates);
    let again = snapshot(&mut client.pods(case)).await;
    assert_eq!(again, rows);
    assert!(fixture.unexpected_routes().is_empty());
    client.close();
    becomes("no watch", || fixture.active_watches("pods") == 0).await;
}

/// A client that reads nothing makes the queue run over; the fixture says so.
#[tokio::test(start_paused = true)]
async fn baseline_churn_fails_when_the_client_falls_behind() {
    use tokio::io::AsyncWriteExt as _;
    let fixture = BaselineFixture::start(BaselineCase::One).await.unwrap();
    let config = std::fs::read_to_string(fixture.kubeconfig_path()).unwrap();
    let server = config
        .split("http://")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    let mut stream = tokio::net::TcpStream::connect(server).await.unwrap();
    let path = "/api/v1/namespaces/ns-000/pods?watch=true&resourceVersion=1000";
    let request = format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    while fixture.active_watches("pods") == 0 {
        tokio::task::yield_now().await;
    }
    let churn = fixture.run_churn().await;
    assert!(!churn.done && churn.sent < EVENTS);
    assert!(churn.failed.unwrap().contains("events behind"));
}
