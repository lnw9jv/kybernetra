//! What the hooks of the performance baseline take for a painted row and for an
//! installed catalog.

mod common;

#[path = "../../cluster/tests/support/baseline_data.rs"]
mod baseline_data;

use std::sync::{Arc, Mutex, MutexGuard};

use baseline_data::{KINDS, validate_kinds};
use gpui_kit::{Entity, Focusable as _, Keystroke, TestAppContext, VisualTestContext};
use kybernetra::catalog::Resource;
use kybernetra::health::{Health, Level};
use kybernetra::session::{CatalogState, Failure, Row, Skipped};
use kybernetra_app::shell::Shell;
use kybernetra_cluster::kube::baseline::{Point::*, RECORDER};
use kybernetra_cluster::mock::{MockCluster, MockConnector};
use kybernetra_cluster::{ContextEntry, Source};

/// A process measures one thing at a time.
static ONE: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|failed| failed.into_inner())
}

fn kind(group: &str, kind: &str) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: format!("{}s", kind.to_lowercase()),
        short_names: vec![],
        namespaced: true,
    }
}

fn rows(names: &[&str]) -> Vec<Row> {
    let row = |name: &&str| Row {
        name: name.to_string(),
        namespace: Some("ns-000".into()),
        uid: format!("u-{name}"),
        ..Row::default()
    };
    names.iter().map(row).collect()
}

/// `count` kinds, Pods and Deployments among them.
fn cluster(count: usize) -> MockCluster {
    let mut kinds = vec![kind("", "Pod"), kind("apps", "Deployment")];
    kinds.extend((2..count).map(|ix| kind("load.example", &format!("Widget{ix:03}"))));
    let cluster = MockCluster::new(kinds);
    cluster.set_rows("", "pods", rows(&["a", "b"]));
    cluster.set_rows("apps", "deployments", rows(&["web"]));
    cluster
}

async fn open(
    cx: &mut TestAppContext,
    cluster: &MockCluster,
) -> (Entity<Shell>, VisualTestContext) {
    let entry = ContextEntry {
        name: "baseline".into(),
        cluster: "baseline".into(),
        namespace: "ns-000".into(),
        source: Source::Demo,
        current: false,
    };
    let mut connector = MockConnector::new();
    connector.add(&entry, cluster.clone());
    common::open_with(cx, vec![entry], Arc::new(connector)).await
}

fn choose(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |shell, window, cx| shell.choose_context(0, window, cx));
}

fn select(shell: &Entity<Shell>, cx: &mut VisualTestContext, kind: Resource) {
    shell.update_in(cx, |shell, _, cx| shell.select(kind, cx));
}

fn frames(shell: &Entity<Shell>, cx: &VisualTestContext) -> usize {
    shell.read_with(cx, |shell, _| shell.baseline().frames())
}

#[gpui_kit::test]
#[allow(clippy::await_holding_lock)] // each test has an executor of its own
async fn baseline_visible_row(cx: &mut TestAppContext) {
    let _alone = alone();
    let cluster = cluster(2);
    let (shell, mut cx) = open(cx, &cluster).await;
    let cx = &mut cx;
    choose(&shell, cx);
    cx.run_until_parked();

    // Deployments on the screen are not the measured rows.
    let run = RECORDER.begin();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!RECORDER.has(run, FirstRender));

    // Neither is a list that has not answered.
    cluster.set_rows("", "pods", vec![]);
    select(&shell, cx, kind("", "Pod"));
    assert!(!RECORDER.has(run, SnapshotReady) && !RECORDER.has(run, FirstRender));
    // Nor an empty one: it is complete, and shows no row.
    cx.run_until_parked();
    assert!(RECORDER.has(run, SnapshotReady) && !RECORDER.has(run, FirstRender));
    assert_eq!(frames(&shell, cx), 0);

    cluster.set_rows("", "pods", rows(&["a", "b"]));
    cx.run_until_parked();
    assert!(RECORDER.has(run, FirstRender));
    // One probe, however many rows are in view.
    let before = frames(&shell, cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(frames(&shell, cx), before + 1);
    let times = RECORDER.finish(run, &[SnapshotReady, FirstRender]);
    assert_eq!(times.unwrap().len(), 2);

    // The Pods still shown belong to that run, not to the next.
    let next = RECORDER.begin();
    cluster.set_rows("", "pods", rows(&["a", "c"]));
    cx.run_until_parked();
    assert!(!RECORDER.has(next, SnapshotReady) && !RECORDER.has(next, FirstRender));
    assert!(frames(&shell, cx) > before + 1, "but its frames count");
    // Once they are left, nothing of them does.
    RECORDER.finish(next, &[]).unwrap();
    select(&shell, cx, kind("apps", "Deployment"));
    cx.run_until_parked();
    let left = frames(&shell, cx);
    select(&shell, cx, kind("", "Pod")); // without a run, as in the switch cycles
    cx.run_until_parked();
    assert_eq!(frames(&shell, cx), left);
}

/// While a list is read again, the rows of before are still painted.
#[gpui_kit::test]
#[allow(clippy::await_holding_lock)]
async fn baseline_refresh_is_not_painted_by_old_rows(cx: &mut TestAppContext) {
    let _alone = alone();
    let cluster = cluster(2);
    let (shell, mut cx) = open(cx, &cluster).await;
    let cx = &mut cx;
    choose(&shell, cx);
    cx.run_until_parked();
    select(&shell, cx, kind("", "Pod"));
    cx.run_until_parked();

    let run = RECORDER.begin();
    cluster.silence_next_watch("", "pods");
    cx.simulate_keystrokes("r");
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!RECORDER.has(run, FirstRender));
    let renewed = Row {
        health: Some(Health {
            ready: 1,
            desired: 1,
            status: "RefreshedA".into(),
            level: Level::Neutral,
        }),
        ..rows(&["a"]).remove(0)
    };
    cluster.set_rows("", "pods", vec![renewed]);
    cx.run_until_parked();
    assert!(RECORDER.has(run, FirstRender));
    let status = shell.read_with(cx, |shell, _| shell.baseline().painted_status());
    assert_eq!(status.as_deref(), Some("RefreshedA"));
    RECORDER.finish(run, &[FirstRender]).unwrap();
}

/// A key counts once the table was painted with what it asked for, also when that is
/// nothing. A frame that shows no other text, as after a change, does not.
#[gpui_kit::test]
#[allow(clippy::await_holding_lock)]
async fn baseline_typed_text(cx: &mut TestAppContext) {
    let _alone = alone();
    let cluster = cluster(2);
    let (shell, mut cx) = open(cx, &cluster).await;
    let cx = &mut cx;
    choose(&shell, cx);
    cx.run_until_parked();
    select(&shell, cx, kind("", "Pod"));
    cx.run_until_parked();
    shell.update_in(cx, |shell, window, cx| {
        let field = shell.search_input().focus_handle(cx);
        field.focus(window, cx);
    });
    cx.run_until_parked();
    let seen = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            let asked = shell.baseline().asked();
            let names: Vec<_> = shell
                .visible_rows()
                .iter()
                .map(|r| r.name.clone())
                .collect();
            (asked, shell.baseline().painted(asked), names)
        })
    };
    // As the harness types: one key a time, straight into the window.
    let press = |cx: &mut VisualTestContext, key: &'static str| {
        let key = Keystroke::parse(key).unwrap();
        cx.update(|window, cx| window.dispatch_keystroke(key, cx));
        cx.run_until_parked();
    };
    let (start, ..) = seen(cx);
    let mut last = std::time::Instant::now();
    for (ix, (key, names)) in [
        ("a", &["a"][..]),
        ("-", &[]),
        ("backspace", &["a"]),
        ("backspace", &["a", "b"]),
    ]
    .into_iter()
    .enumerate()
    {
        press(cx, key);
        let (asked, painted, shown) = seen(cx);
        assert_eq!(
            (asked, &shown[..]),
            (
                start + ix as u64 + 1,
                &names.iter().map(|n| n.to_string()).collect::<Vec<_>>()[..]
            )
        );
        let painted = painted.expect("painted");
        assert!(painted > last, "a paint of its own");
        last = painted;
    }
    cluster.set_rows("", "pods", rows(&["a", "c"]));
    cx.run_until_parked();
    let (asked, painted, _) = seen(cx);
    assert_eq!((asked, painted), (start + 4, Some(last)));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.baseline().painted(asked - 1),
            None,
            "another came since"
        );
    });
}

#[gpui_kit::test]
#[allow(clippy::await_holding_lock)]
async fn baseline_catalog(cx: &mut TestAppContext) {
    let _alone = alone();
    let cluster = cluster(KINDS);
    let (shell, mut cx) = open(cx, &cluster).await;
    let cx = &mut cx;
    let valid = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, _| match shell.session().catalog() {
            CatalogState::Ready(kinds) => validate_kinds(kinds, shell.session().skipped()),
            _ => Err("no catalog".into()),
        })
    };

    // While it loads, and when it is refused.
    let run = RECORDER.begin();
    let gate = cluster.hold();
    choose(&shell, cx);
    cx.run_until_parked();
    assert!(!RECORDER.has(run, Catalog));
    // An answer to a choice that was made again belongs to the old one.
    let again = RECORDER.begin();
    cluster.reject_auth(1);
    choose(&shell, cx);
    gate.release();
    cx.run_until_parked();
    let failed = shell.read_with(cx, |shell, _| {
        matches!(
            shell.session().catalog(),
            CatalogState::Failed(Failure::Unauthorized(_))
        )
    });
    assert!(failed && !RECORDER.has(again, Catalog));

    // With a group missing the catalog is there, and is not the one to measure.
    cluster.skip_groups(Skipped {
        forbidden: 0,
        unavailable: 1,
    });
    choose(&shell, cx);
    cx.run_until_parked();
    assert!(!RECORDER.has(again, Catalog) && valid(cx).is_err());

    cluster.skip_groups(Skipped::default());
    let run = RECORDER.begin();
    choose(&shell, cx);
    cx.run_until_parked();
    assert_eq!(RECORDER.finish(run, &[Catalog]).unwrap().len(), 1);
    valid(cx).unwrap();
    cx.simulate_keystrokes(":");
    cx.simulate_input("widget499");
    let found = shell.read_with(cx, |shell, _| {
        let matches = shell.picker().expect("open").matches();
        matches
            .iter()
            .map(|kind| kind.plural.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(found, ["widget499s"]);
}

#[gpui_kit::test]
#[allow(clippy::await_holding_lock)]
async fn baseline_catalog_lacks_a_kind(cx: &mut TestAppContext) {
    let _alone = alone();
    let (shell, mut cx) = open(cx, &cluster(KINDS - 1)).await;
    choose(&shell, &mut cx);
    cx.run_until_parked();
    shell.read_with(&cx, |shell, _| {
        let CatalogState::Ready(kinds) = shell.session().catalog() else {
            panic!("no catalog");
        };
        assert!(validate_kinds(kinds, Skipped::default()).is_err());
    });
}
