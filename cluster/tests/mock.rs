use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use k8s_openapi::jiff::Timestamp;

use futures::channel::mpsc;
use futures::executor::block_on;
use futures::stream::BoxStream;
use futures::{FutureExt, StreamExt};
use kybernetra::catalog::Resource;
use kybernetra::cluster::Access;
use kybernetra::exec::{ExecEnd, ExecEvent, ExecInput, ExecRequest};
use kybernetra::health::Level;
use kybernetra::logs::{LogEnd, LogEvent, LogRequest};
use kybernetra::session::{Failure, Row, WatchUpdate};
use kybernetra::topology::{ContainerKind, ObjectRef};
use kybernetra_cluster::mock::{MockCluster, MockConnector, demo};
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{Backend, Connector as _, ContextEntry, Source};

fn kind(group: &str, plural: &str) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: plural.into(),
        singular: plural.into(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    }
}

fn row(name: &str) -> Row {
    Row {
        name: name.into(),
        namespace: Some("ns".into()),
        uid: format!("uid-{name}"),
        ..Default::default()
    }
}

fn entry(name: &str, source: Source) -> ContextEntry {
    ContextEntry {
        name: name.into(),
        cluster: name.into(),
        namespace: "ns".into(),
        source,
        current: false,
    }
}

/// A cluster with one kind and one row, already connected.
fn connected() -> (MockCluster, Arc<dyn Backend>) {
    let cluster = MockCluster::new(vec![kind("apps", "deployments")]);
    cluster.set_rows("apps", "deployments", vec![row("first")]);
    let mut connector = MockConnector::new();
    let e = entry("a", Source::Demo);
    connector.add(&e, cluster.clone());
    let backend = block_on(kybernetra_cluster::Connector::connect(
        &connector,
        &e,
        Store::temp(),
    ))
    .unwrap();
    (cluster, backend)
}

#[test]
fn watch_starts_with_current_rows_and_follows_updates() {
    let (cluster, backend) = connected();
    let mut stream = backend.watch(&kind("apps", "deployments"), Some("ns"));

    assert_eq!(
        block_on(stream.next()),
        Some(WatchUpdate::Snapshot(vec![row("first")]))
    );
    cluster.set_rows("apps", "deployments", vec![row("new")]);
    assert_eq!(
        block_on(stream.next()),
        Some(WatchUpdate::Snapshot(vec![row("new")]))
    );
}

#[test]
fn a_mock_list_arrives_when_its_clock_says() {
    let (cluster, backend) = connected();
    cluster.set_clock(100);
    let mut stream = backend.watch_timed(&kind("apps", "deployments"), Some("ns"));
    let mut at = || block_on(stream.next()).unwrap().at;
    assert_eq!(at(), Some(100));
    cluster.set_clock(200);
    cluster.set_rows("apps", "deployments", vec![]);
    assert_eq!(at(), Some(200));
    cluster.disconnect("apps", "deployments", "reset");
    assert_eq!(at(), None);
}

#[test]
fn set_rows_only_reaches_watches_of_that_kind() {
    let (cluster, backend) = connected();
    let mut other = backend.watch(&kind("", "pods"), Some("ns"));
    assert_eq!(block_on(other.next()), Some(WatchUpdate::Snapshot(vec![])));

    cluster.set_rows("apps", "deployments", vec![row("new")]);
    assert!(other.next().now_or_never().is_none());
}

#[test]
fn dropping_a_watch_releases_it() {
    let (cluster, backend) = connected();
    let stream = backend.watch(&kind("apps", "deployments"), Some("ns"));
    assert_eq!(cluster.active_requests(), 1);
    assert_eq!(backend.active_requests(), 1);

    drop(stream);
    assert_eq!(cluster.active_requests(), 0);
}

#[test]
fn held_discovery_waits_for_release() {
    let (cluster, backend) = connected();
    let gate = cluster.hold();
    let mut discovery = backend.discover();

    block_on(async {
        assert!(matches!(futures::poll!(discovery.as_mut()), Poll::Pending));
        gate.release();
        let catalog = discovery.await.expect("discovery").resources;
        assert_eq!(catalog, vec![kind("apps", "deployments")]);
    });
}

#[test]
fn only_the_next_discovery_is_held() {
    let (cluster, backend) = connected();
    let _gate = cluster.hold();
    let _held = backend.discover();

    assert!(block_on(backend.discover()).is_ok());
}

#[test]
fn dropping_a_gate_releases_discovery() {
    let (cluster, backend) = connected();
    let gate = cluster.hold();
    let discovery = backend.discover();

    drop(gate);
    assert!(block_on(discovery).is_ok());
}

#[test]
fn dropping_held_discovery_releases_it() {
    let (cluster, backend) = connected();
    let _gate = cluster.hold();
    let mut discovery = backend.discover();
    block_on(async { assert!(futures::poll!(discovery.as_mut()).is_pending()) });
    assert_eq!(cluster.active_requests(), 1);

    drop(discovery);
    assert_eq!(cluster.active_requests(), 0);
}

#[test]
fn completed_discovery_releases_it() {
    let (cluster, backend) = connected();
    block_on(backend.discover()).unwrap();
    assert_eq!(cluster.active_requests(), 0);
}

#[test]
fn forbidden_kind_reports_and_ends() {
    let (cluster, backend) = connected();
    cluster.forbid("", "pods");
    let mut stream = backend.watch(&kind("", "pods"), Some("ns"));

    assert!(matches!(
        block_on(stream.next()),
        Some(WatchUpdate::Failed(Failure::Forbidden(_)))
    ));
    assert_eq!(block_on(stream.next()), None);
    assert_eq!(cluster.active_requests(), 0);
}

#[test]
fn disconnect_is_reported_and_stream_stays_open() {
    let (cluster, backend) = connected();
    let mut stream = backend.watch(&kind("apps", "deployments"), Some("ns"));
    block_on(stream.next());

    cluster.disconnect("apps", "deployments", "eof");
    assert_eq!(
        block_on(stream.next()),
        Some(WatchUpdate::Failed(Failure::Disconnected("eof".into())))
    );
    assert_eq!(cluster.active_requests(), 1);

    cluster.set_rows("apps", "deployments", vec![row("again")]);
    assert_eq!(
        block_on(stream.next()),
        Some(WatchUpdate::Snapshot(vec![row("again")]))
    );
}

#[test]
fn rejected_auth_then_success() {
    let cluster = MockCluster::new(vec![]);
    cluster.reject_auth(1);
    let mut connector = MockConnector::new();
    let e = entry("a", Source::Demo);
    connector.add(&e, cluster.clone());
    let connect = || {
        block_on(kybernetra_cluster::Connector::connect(
            &connector,
            &e,
            Store::temp(),
        ))
    };

    assert!(matches!(connect(), Err(Failure::Unauthorized(_))));
    assert!(connect().is_ok());
    assert_eq!(cluster.connects(), 2);
}

#[test]
fn unknown_context_is_a_config_failure() {
    let connector = MockConnector::new();
    let result = block_on(kybernetra_cluster::Connector::connect(
        &connector,
        &entry("nope", Source::Demo),
        Store::temp(),
    ));
    assert!(matches!(result, Err(Failure::Config(_))));
}

#[test]
fn demo_lists_staging_then_mock_slow_without_connecting() {
    let (contexts, connector) = demo();

    let labels: Vec<_> = contexts.iter().map(|c| c.label()).collect();
    assert_eq!(labels, ["staging (demo)", "mock-slow (demo)"]);
    for entry in &contexts {
        assert_eq!(entry.source, Source::Demo);
        assert!(!entry.current);
        assert_eq!(entry.namespace, "payments");
        assert_eq!(
            connector.cluster(entry).expect("demo cluster").connects(),
            0
        );
    }
}

#[test]
fn source_suffixes_cannot_hide_a_context_name() {
    let lookalike = entry("staging (demo)", Source::Kubeconfig);
    let other = entry("staging (demo) (kubeconfig)", Source::Kubeconfig);
    assert_ne!(lookalike.label(), other.label());
    assert_eq!(lookalike.label(), "staging (demo) (kubeconfig)");
    assert_eq!(entry("staging", Source::Demo).label(), "staging (demo)");
    assert_eq!(
        entry("prod", Source::Kubeconfig).label(),
        "prod (kubeconfig)"
    );
}

#[test]
fn connector_routes_by_id_for_lookalike_names() {
    let demo_staging = entry("staging", Source::Demo);
    let lookalike = entry("staging (demo)", Source::Kubeconfig);
    assert_ne!(demo_staging.label(), lookalike.label());
    assert_ne!(demo_staging.id(), lookalike.id());

    let first = MockCluster::new(vec![kind("", "first")]);
    let second = MockCluster::new(vec![kind("", "second")]);
    let mut connector = MockConnector::new();
    connector.add(&demo_staging, first.clone());
    connector.add(&lookalike, second.clone());

    let a = block_on(kybernetra_cluster::Connector::connect(
        &connector,
        &demo_staging,
        Store::temp(),
    ))
    .unwrap();
    assert_eq!((first.connects(), second.connects()), (1, 0));
    assert_eq!(
        block_on(a.discover()).unwrap().resources,
        vec![kind("", "first")]
    );

    let b = block_on(kybernetra_cluster::Connector::connect(
        &connector,
        &lookalike,
        Store::temp(),
    ))
    .unwrap();
    assert_eq!((first.connects(), second.connects()), (1, 1));
    assert_eq!(
        block_on(b.discover()).unwrap().resources,
        vec![kind("", "second")]
    );
}

fn writable_for(connector: &MockConnector, entry: &ContextEntry) -> Store {
    let store = Store::temp();
    let identity = block_on(connector.cluster(entry).unwrap().identity());
    let seen = match store.access(None, &identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only before opening, got {other:?}"),
    };
    match store.turn_read_only_off(None, seen.as_ref(), &identity) {
        Ok(Access::Writable(_)) => store,
        other => panic!("expected writable, got {other:?}"),
    }
}

fn demo_backend(index: usize) -> (ContextEntry, Arc<dyn Backend>) {
    let (contexts, connector) = demo();
    let entry = contexts[index].clone();
    // mock-slow waits 3 s on a timer; tests do not.
    connector.cluster(&entry).unwrap().delay(Duration::ZERO);
    let store = writable_for(&connector, &entry);
    let backend = block_on(kybernetra_cluster::Connector::connect(
        &connector, &entry, store,
    ))
    .unwrap();
    (entry, backend)
}

#[test]
fn demo_mock_slow_has_a_kind_staging_lacks() {
    let plurals = |index| -> Vec<String> {
        let (_, backend) = demo_backend(index);
        block_on(backend.discover())
            .unwrap()
            .resources
            .into_iter()
            .map(|r| r.plural)
            .collect()
    };

    assert!(!plurals(0).contains(&"slowwidgets".to_string()));
    let slow = plurals(1);
    assert!(slow.contains(&"slowwidgets".to_string()));
    assert!(slow.contains(&"deployments".to_string()));
}

#[test]
fn demo_widget_groups_have_distinct_rows() {
    let (_, backend) = demo_backend(0);
    let catalog = block_on(backend.discover()).unwrap().resources;
    let widgets: Vec<_> = catalog.iter().filter(|r| r.plural == "widgets").collect();
    assert_eq!(widgets.len(), 2);

    let first =
        |resource: &Resource| match block_on(backend.watch(resource, Some("payments")).next()) {
            Some(WatchUpdate::Snapshot(rows)) => rows,
            other => panic!("expected a snapshot, got {other:?}"),
        };
    let (a, b) = (first(widgets[0]), first(widgets[1]));
    assert!(!a.is_empty());
    assert_ne!(a, b);
}

#[test]
fn demo_endpoint_slices_are_listed_for_workloads_with_pods() {
    let (_, backend) = demo_backend(0);
    let catalog = block_on(backend.discover()).unwrap().resources;
    let slices = catalog
        .iter()
        .find(|r| r.group == "discovery.k8s.io" && r.plural == "endpointslices")
        .expect("endpoint slices");
    let Some(WatchUpdate::Snapshot(rows)) =
        block_on(backend.watch(slices, Some("payments")).next())
    else {
        panic!("expected a snapshot");
    };
    let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "checkout-7d9f",
            "ledger-5c4b",
            "notifier-58cc",
            "refunds-9c6f"
        ]
    );
    assert!(!names.contains(&"reconciler-7b5d"));
    let titles: Vec<_> = rows[0]
        .extra
        .columns
        .iter()
        .map(|column| column.title.as_str())
        .collect();
    assert_eq!(titles, ["AddressType", "Ports", "Endpoints"]);
    let refunds = rows
        .iter()
        .find(|row| row.name == "refunds-9c6f")
        .expect("refunds slice");
    assert_eq!(refunds.extra.cells[0], "IPv4");
    assert_eq!(refunds.extra.cells[1], "8080");
    assert_eq!(refunds.extra.cells[2], "10.1.2.14,10.1.2.15");
    assert_eq!(
        refunds
            .labels
            .as_deref()
            .and_then(|labels| labels.get("kubernetes.io/service-name"))
            .map(String::as_str),
        Some("refunds")
    );
}

#[test]
fn demo_staging_deployments_match_the_m1_rows() {
    let (_, backend) = demo_backend(0);
    let deployments = block_on(backend.discover())
        .unwrap()
        .resources
        .into_iter()
        .find(|r| r.plural == "deployments")
        .unwrap();

    let Some(WatchUpdate::Snapshot(rows)) =
        block_on(backend.watch(&deployments, Some("payments")).next())
    else {
        panic!("expected a snapshot");
    };
    let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names[..2], ["checkout", "ledger"]);
    assert!(
        rows.iter()
            .all(|r| r.namespace.as_deref() == Some("payments"))
    );
    let mut uids: Vec<_> = rows.iter().map(|r| &r.uid).collect();
    uids.dedup();
    assert_eq!(uids.len(), rows.len());
}

#[test]
fn delayed_discovery_waits_on_the_timer_then_completes() {
    let (cluster, backend) = connected();
    cluster.delay(Duration::from_millis(30));
    let mut discovery = backend.discover();

    block_on(async {
        assert!(futures::poll!(discovery.as_mut()).is_pending());
        assert_eq!(cluster.active_requests(), 1);
        assert!(discovery.await.is_ok());
    });
    assert_eq!(cluster.active_requests(), 0);
}

#[test]
fn dropping_an_unpolled_discovery_releases_it() {
    let (cluster, backend) = connected();
    let discovery = backend.discover();
    assert_eq!(cluster.active_requests(), 1);

    drop(discovery);
    assert_eq!(cluster.active_requests(), 0);
}

#[test]
fn demo_uids_are_unique_and_have_no_empty_group_part() {
    let (contexts, connector) = demo();
    let backend = block_on(kybernetra_cluster::Connector::connect(
        &connector,
        &contexts[0],
        Store::temp(),
    ))
    .unwrap();

    let mut uids = Vec::new();
    for resource in block_on(backend.discover()).unwrap().resources {
        if let Some(WatchUpdate::Snapshot(rows)) = block_on(backend.watch(&resource, None).next()) {
            uids.extend(rows.into_iter().map(|r| r.uid));
        }
    }
    assert!(!uids.is_empty());
    assert!(uids.iter().all(|uid| !uid.ends_with('.')));
    let mut sorted = uids.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), uids.len(), "duplicate demo UIDs");
}

#[test]
fn demo_events_are_listed_as_the_server_prints_them() {
    let before = Timestamp::now().as_second();
    let (_, backend) = demo_backend(0);
    let after = Timestamp::now().as_second();
    let catalog = block_on(backend.discover()).unwrap().resources;
    let events = catalog
        .iter()
        .find(|r| r.group.is_empty() && r.plural == "events")
        .expect("events kind");
    assert_eq!(
        (events.kind.as_str(), events.short_names.clone()),
        ("Event", vec!["ev".into()])
    );
    let Some(WatchUpdate::Snapshot(rows)) = block_on(backend.watch(events, None).next()) else {
        panic!("expected a snapshot");
    };
    assert!(!rows.is_empty());
    for row in &rows {
        let titles: Vec<&str> = row.extra.columns.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Last Seen", "Type", "Reason", "Object", "Message"]);
        let object = &row.extra.cells[3];
        let (_, name) = object.split_once('/').expect("kind/name");
        assert!(
            row.name.starts_with(&format!("{name}.")),
            "{} vs {object}",
            row.name
        );
    }
    assert!(
        rows.iter()
            .any(|r| r.extra.cells[1] == "Normal" && r.extra.cells[3].starts_with("pod/"))
    );
    assert!(
        rows.iter()
            .any(|r| r.extra.cells[1] == "Warning" && r.extra.cells[3].starts_with("pod/"))
    );

    let refunds = rows
        .iter()
        .find(|r| r.extra.cells[3] == "deployment/refunds")
        .expect("deployment/refunds");
    assert_eq!(refunds.extra.cells[0], "5m");
    let created = refunds.created.expect("a time");
    assert!(
        (before - 300..=after - 300).contains(&created),
        "refunds was created at {created}, not 300 s before {before}..={after}"
    );

    let warning = rows
        .iter()
        .find(|r| r.extra.cells[1] == "Warning" && r.extra.cells[3].starts_with("pod/notifier-"))
        .expect("notifier warning");
    assert_eq!(warning.extra.cells[0], "<1m");
    let created = warning.created.expect("a time");
    assert!(
        (before - 10_790..=after - 10_790).contains(&created),
        "notifier's warning was created at {created}, not 10,790 s before {before}..={after}"
    );

    // mock-slow has no Event: its one workload is an hour old and well.
    let (_, backend) = demo_backend(1);
    let catalog = block_on(backend.discover()).unwrap().resources;
    let events = catalog
        .iter()
        .find(|r| r.group.is_empty() && r.plural == "events")
        .expect("events kind");
    assert_eq!(
        block_on(backend.watch(events, None).next()),
        Some(WatchUpdate::Snapshot(vec![]))
    );
}

#[test]
fn demo_discovers_rs_and_svc() {
    let (_, backend) = demo_backend(0);
    let catalog = block_on(backend.discover()).unwrap().resources;
    let find = |group: &str, plural: &str| {
        catalog
            .iter()
            .find(|r| r.group == group && r.plural == plural)
            .unwrap_or_else(|| panic!("{plural} missing"))
    };

    let rs = find("apps", "replicasets");
    assert_eq!(
        (rs.version.as_str(), rs.kind.as_str()),
        ("v1", "ReplicaSet")
    );
    assert_eq!(rs.short_names, ["rs"]);
    assert!(rs.namespaced);
    let svc = find("", "services");
    assert_eq!((svc.version.as_str(), svc.kind.as_str()), ("v1", "Service"));
    assert_eq!(svc.short_names, ["svc"]);
    assert!(svc.namespaced);

    // The existing kinds, including both ambiguous Widget groups, remain.
    for (group, plural) in [
        ("", "configmaps"),
        ("apps", "deployments"),
        ("", "pods"),
        ("", "nodes"),
        ("a.example", "widgets"),
        ("b.example", "widgets"),
    ] {
        find(group, plural);
    }
}

fn other(name: &str) -> Row {
    Row {
        namespace: Some("elsewhere".into()),
        ..row(name)
    }
}

fn snapshot_names(update: Option<WatchUpdate>) -> Vec<String> {
    match update {
        Some(WatchUpdate::Snapshot(rows)) => rows.into_iter().map(|r| r.name).collect(),
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[test]
fn a_namespaced_watch_sees_only_its_own_namespace() {
    let (cluster, backend) = connected();
    cluster.set_rows("apps", "deployments", vec![row("mine"), other("theirs")]);
    let deployments = kind("apps", "deployments");

    let mut scoped = backend.watch(&deployments, Some("ns"));
    assert_eq!(snapshot_names(block_on(scoped.next())), ["mine"]);
    // A later push is filtered the same way.
    cluster.set_rows(
        "apps",
        "deployments",
        vec![row("mine"), row("more"), other("theirs")],
    );
    assert_eq!(snapshot_names(block_on(scoped.next())), ["mine", "more"]);

    let mut everywhere = backend.watch(&deployments, None);
    assert_eq!(snapshot_names(block_on(everywhere.next())).len(), 3);

    let mut nodes = kind("", "nodes");
    nodes.namespaced = false;
    cluster.set_rows("", "nodes", vec![other("n1")]);
    let mut unscoped = backend.watch(&nodes, Some("ns"));
    assert_eq!(snapshot_names(block_on(unscoped.next())), ["n1"]);
}

fn pod_ref(backend: &Arc<dyn Backend>, name: &str) -> ObjectRef {
    let found = block_on(backend.discover()).unwrap().resources;
    let pods = found.into_iter().find(|r| r.plural == "pods").unwrap();
    ObjectRef {
        resource: pods,
        namespace: "payments".into(),
        name: name.into(),
        uid: format!("{name}.pods.core"),
    }
}

fn log_of(pod: ObjectRef, container: &str, previous: bool) -> LogRequest {
    LogRequest {
        pod,
        container: container.into(),
        previous,
    }
}

const CHECKOUT: &str = "checkout-7d9f-abcde";

#[test]
fn a_log_stream_delivers_history_then_new_lines() {
    let (contexts, connector) = demo();
    let cluster = connector.cluster(&contexts[0]).unwrap();
    let backend = block_on(connector.connect(&contexts[0], Store::temp())).unwrap();
    let mut log = backend.logs(log_of(pod_ref(&backend, CHECKOUT), "app", false));
    let Some(LogEvent::Lines(first)) = block_on(log.next()) else {
        panic!("expected the history first");
    };
    assert!(!first.is_empty());
    cluster.push_log(CHECKOUT, "app", &["one more"]);
    assert_eq!(
        block_on(log.next()),
        Some(LogEvent::Lines(vec!["one more".into()]))
    );
    cluster.end_log(CHECKOUT, "app", LogEnd::Gone);
    assert_eq!(block_on(log.next()), Some(LogEvent::Ended(LogEnd::Gone)));
    assert_eq!(block_on(log.next()), None);
}

#[test]
fn a_previous_log_ends_by_itself() {
    let (_, backend) = demo_backend(0);
    let mut log = backend.logs(log_of(pod_ref(&backend, CHECKOUT), "app", true));
    let Some(LogEvent::Lines(lines)) = block_on(log.next()) else {
        panic!("expected lines");
    };
    assert_eq!(lines.last().unwrap(), "panic: missing DATABASE_URL");
    assert_eq!(
        block_on(log.next()),
        Some(LogEvent::Ended(LogEnd::Finished))
    );
    assert_eq!(block_on(log.next()), None);
}

#[test]
fn dropping_a_log_stream_releases_it() {
    let (_, backend) = demo_backend(0);
    let log = backend.logs(log_of(pod_ref(&backend, CHECKOUT), "app", false));
    assert_eq!(backend.active_requests(), 1);
    drop(log);
    assert_eq!(backend.active_requests(), 0);
}

#[test]
fn the_demo_checkout_pod_has_two_containers() {
    let (_, backend) = demo_backend(0);
    let found = block_on(backend.containers(pod_ref(&backend, CHECKOUT))).unwrap();
    let got: Vec<_> = found
        .iter()
        .map(|c| (c.name.as_str(), c.kind, c.restarts))
        .collect();
    assert_eq!(
        got,
        [
            ("app", ContainerKind::Regular, 2),
            ("migrate", ContainerKind::Init, 0)
        ]
    );
    let mut wrong = pod_ref(&backend, CHECKOUT);
    wrong.uid = "another".into();
    assert_eq!(block_on(backend.containers(wrong)), Err(LogEnd::Replaced));
}

fn shell(
    backend: &Arc<dyn Backend>,
    pod: ObjectRef,
) -> (mpsc::Sender<ExecInput>, BoxStream<'static, ExecEvent>) {
    let (tx, rx) = mpsc::channel(16);
    let container = "app".into();
    let revision = match block_on(backend.access()) {
        Access::Writable(revision) => revision,
        other => panic!("expected writable, got {other:?}"),
    };
    (
        tx,
        backend.exec(ExecRequest { pod, container }, revision, rx),
    )
}

/// All it prints until it waits, and how it ended.
fn printed(events: &mut BoxStream<'static, ExecEvent>) -> (String, Option<ExecEnd>) {
    let mut text = Vec::new();
    while let Some(Some(event)) = events.next().now_or_never() {
        match event {
            ExecEvent::Opened => {}
            ExecEvent::Output(bytes) => text.extend(bytes),
            ExecEvent::Ended(end) => return (String::from_utf8(text).unwrap(), Some(end)),
        }
    }
    (String::from_utf8(text).unwrap(), None)
}

#[test]
fn the_synthetic_shell_answers_and_exits() {
    let (_, backend) = demo_backend(0);
    let (mut keys, mut events) = shell(&backend, pod_ref(&backend, CHECKOUT));
    assert!(printed(&mut events).0.contains("Try: help"));
    assert_eq!(backend.active_requests(), 1);
    let mut press = |bytes: &[u8]| keys.try_send(ExecInput::Bytes(bytes.into())).unwrap();
    press("echo กx\x7fข\x1b[A\r".as_bytes());
    assert!(printed(&mut events).0.contains("\r\nกข\r\n"));
    press(b"exit 3\r");
    assert_eq!(printed(&mut events).1, Some(ExecEnd::Exited(3)));
    assert_eq!(events.next().now_or_never(), Some(None));
    drop(events);
    assert_eq!(backend.active_requests(), 0);
}

#[test]
fn a_shell_opens_only_in_the_pod_asked_for() {
    let (_, backend) = demo_backend(0);
    let pod = pod_ref(&backend, CHECKOUT);
    let other = ObjectRef {
        uid: "other".into(),
        ..pod.clone()
    };
    let missing = ObjectRef {
        name: "missing".into(),
        ..pod
    };
    for (pod, end) in [(other, ExecEnd::Replaced), (missing, ExecEnd::Gone)] {
        let (_keys, mut events) = shell(&backend, pod);
        assert_eq!(
            events.next().now_or_never(),
            Some(Some(ExecEvent::Ended(end)))
        );
    }
}

#[test]
fn typed_text_is_kept_only_when_a_test_asks() {
    let (contexts, connector) = demo();
    let cluster = connector.cluster(&contexts[0]).unwrap();
    let store = writable_for(&connector, &contexts[0]);
    let backend = block_on(connector.connect(&contexts[0], store)).unwrap();
    for (index, recorded) in [(0, false), (1, true)] {
        if recorded {
            cluster.record_exec_input();
        }
        let (mut keys, mut events) = shell(&backend, pod_ref(&backend, CHECKOUT));
        let input = ExecInput::Bytes(b"hunter2".into());
        keys.try_send(input.clone()).unwrap();
        assert!(printed(&mut events).0.contains("hunter2"), "it was read");
        assert_eq!(cluster.exec_input(index), recorded.then(|| vec![input]));
    }
}

/// The demo is where the look of every state can be checked without a cluster.
#[test]
fn the_demo_shows_every_level() {
    let (_, backend) = demo_backend(0);
    let catalog = block_on(backend.discover()).unwrap().resources;
    let rows = |plural: &str| -> Vec<Row> {
        let resource = catalog.iter().find(|r| r.plural == plural).unwrap();
        match block_on(backend.watch(resource, Some("payments")).next()) {
            Some(WatchUpdate::Snapshot(rows)) => rows,
            other => panic!("{plural}: {other:?}"),
        }
    };
    let deployments: Vec<_> = rows("deployments")
        .into_iter()
        .map(|row| {
            let health = row.health.unwrap();
            assert!(row.created.is_some());
            (
                row.name,
                health.ready,
                health.desired,
                health.status,
                health.level,
            )
        })
        .collect();
    let expected = [
        ("checkout", 1, 1, "Available", Level::Good),
        ("ledger", 1, 1, "Available", Level::Good),
        ("notifier", 0, 1, "Unavailable", Level::Bad),
        ("reconciler", 0, 0, "Scaled to 0", Level::Neutral),
        ("refunds", 1, 2, "Degraded", Level::Warning),
    ]
    .map(|(name, ready, desired, status, level)| {
        (name.to_string(), ready, desired, status.to_string(), level)
    });
    assert_eq!(deployments, expected);

    let mut waiting = 0;
    for row in rows("pods") {
        let containers = block_on(backend.containers(pod_ref(&backend, &row.name))).unwrap();
        if let Some(reason) = containers.into_iter().find_map(|c| c.waiting) {
            assert_eq!(row.health.unwrap().status, reason);
            waiting += 1;
        }
    }
    assert_eq!(waiting, 2);
}

#[test]
fn contexts_on_one_mock_cluster_share_its_identity() {
    use kybernetra::cluster::{ClusterId, EndpointId, Identity};

    let identity = Identity::Known {
        cluster: ClusterId::new("uid-1"),
        endpoint: EndpointId::new("sha256:one"),
    };
    let cluster = MockCluster::new(vec![]);
    cluster.set_identity(identity.clone());
    let mut connector = MockConnector::new();
    let a = entry("a", Source::Demo);
    let b = entry("b", Source::Demo);
    connector.add(&a, cluster.clone());
    connector.add(&b, cluster.clone());
    let first = block_on(kybernetra_cluster::Connector::connect(
        &connector,
        &a,
        Store::temp(),
    ))
    .unwrap();
    let second = block_on(kybernetra_cluster::Connector::connect(
        &connector,
        &b,
        Store::temp(),
    ))
    .unwrap();
    assert_eq!(block_on(first.identity()), identity);
    assert_eq!(block_on(second.identity()), identity);

    let other_identity = Identity::Known {
        cluster: ClusterId::new("uid-2"),
        endpoint: EndpointId::new("sha256:two"),
    };
    let other = MockCluster::new(vec![]);
    other.set_identity(other_identity.clone());
    let mut other_connector = MockConnector::new();
    let c = entry("c", Source::Demo);
    other_connector.add(&c, other);
    let third = block_on(kybernetra_cluster::Connector::connect(
        &other_connector,
        &c,
        Store::temp(),
    ))
    .unwrap();
    assert_eq!(block_on(third.identity()), other_identity);
    assert_ne!(identity, other_identity);
}

#[test]
fn a_mock_cluster_that_was_not_named_is_unclear() {
    let (_, backend) = connected();
    assert_eq!(
        block_on(backend.identity()),
        kybernetra::cluster::Identity::Unclear(kybernetra_cluster::UNKNOWN_TEXT)
    );
}

#[test]
fn a_context_can_move_to_a_known_cluster() {
    use kybernetra::cluster::{ClusterId, EndpointId, Identity};

    let context = entry("ctx", Source::Kubeconfig);
    let first = MockCluster::new(vec![]);
    let first_identity = Identity::Known {
        cluster: ClusterId::new("uid-a"),
        endpoint: EndpointId::new("sha256:one"),
    };
    first.set_identity(first_identity.clone());
    let second = MockCluster::new(vec![]);
    let second_identity = Identity::Known {
        cluster: ClusterId::new("uid-b"),
        endpoint: EndpointId::new("sha256:two"),
    };
    second.set_identity(second_identity.clone());

    let mut before = MockConnector::new();
    before.add(&context, first);
    let mut after = MockConnector::new();
    after.add(&context, second);

    let a = block_on(kybernetra_cluster::Connector::connect(
        &before,
        &context,
        Store::temp(),
    ))
    .unwrap();
    let b = block_on(kybernetra_cluster::Connector::connect(
        &after,
        &context,
        Store::temp(),
    ))
    .unwrap();
    assert_eq!(block_on(a.identity()), first_identity);
    assert_eq!(block_on(b.identity()), second_identity);
}

#[test]
fn demo_clusters_are_known_and_distinct() {
    use kybernetra::cluster::{ClusterId, EndpointId, Identity};

    let (contexts, connector) = demo();
    let mut clusters = Vec::new();
    for context in &contexts {
        let backend = block_on(kybernetra_cluster::Connector::connect(
            &connector,
            context,
            Store::temp(),
        ))
        .unwrap();
        let Identity::Known { cluster, endpoint } = block_on(backend.identity()) else {
            panic!("demo cluster {} must be known", context.name);
        };
        assert_eq!(endpoint, EndpointId::new(cluster.as_str()));
        assert!(
            cluster.as_str().contains(':'),
            "a real UID cannot hold a colon: {}",
            cluster.as_str()
        );
        clusters.push(cluster);
    }
    assert_eq!(
        clusters,
        [
            ClusterId::new("demo:staging"),
            ClusterId::new("demo:mock-slow")
        ]
    );
}

#[test]
fn the_mock_marks_the_cluster_for_every_context() {
    let (contexts, mut connector) = demo();
    let store = writable_for(&connector, &contexts[0]);
    let mut second = contexts[0].clone();
    second.name = "staging-again".into();
    let cluster = connector.cluster(&contexts[0]).unwrap();
    connector.add(&second, cluster);
    let revision = match store.access(
        None,
        &block_on(connector.cluster(&contexts[0]).unwrap().identity()),
    ) {
        Access::Writable(revision) => revision,
        other => panic!("expected writable, got {other:?}"),
    };

    block_on(async {
        let first = kybernetra_cluster::Connector::connect(&connector, &contexts[0], store.clone())
            .await
            .unwrap();
        let second = kybernetra_cluster::Connector::connect(&connector, &second, store.clone())
            .await
            .unwrap();
        assert!(!first.production().await);
        assert_eq!(first.set_production(true).await, Ok(()));
        assert!(first.production().await);
        assert!(second.production().await);
        assert_eq!(second.access().await, Access::Writable(revision));
        assert_eq!(first.set_production(false).await, Ok(()));
        assert!(!second.production().await);
    });
}
