//! The marks of the M6.0 performance baseline through the real client. On its own,
//! because the recorder measures one Pod watch in a process at a time.

#[path = "support/baseline_fixture.rs"]
mod baseline_fixture;

use std::time::Duration;

use baseline_fixture::data::{BaselineCase, PODS, validate_pods};
use baseline_fixture::{BaselineFixture, PAGE};
use futures::StreamExt as _;
use kybernetra::session::WatchUpdate;
use kybernetra_cluster::Connector as _;
use kybernetra_cluster::kube::baseline::{Point::*, RECORDER};
use kybernetra_cluster::kube::{self, Io};
use kybernetra_cluster::settings::Store;

async fn becomes(what: &str, check: impl Fn() -> bool) {
    for _ in 0..3_000 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

/// The first page counts while the last is still to come.
#[tokio::test]
async fn baseline_marks_follow_the_pages() {
    let case = BaselineCase::All;
    let fixture = BaselineFixture::start(case).await.unwrap();
    fixture.hold_last_page();
    let io = Io::new().unwrap();
    let contexts = kube::from_paths(vec![fixture.kubeconfig_path()], &io);
    let (entries, connector) = contexts.unwrap().unwrap();
    let backend = connector.connect(&entries[0], Store::temp()).await.unwrap();
    let found = backend.discover().await.unwrap().resources;
    let pods = found.iter().find(|kind| kind.plural == "pods").unwrap();

    let run = RECORDER.begin();
    let mut updates = backend.watch(pods, None);
    becomes("all pages but one", || {
        fixture.pages_served() == PODS / PAGE - 1
    })
    .await;
    becomes("a first response", || RECORDER.has(run, FirstResponse)).await;
    assert!(!RECORDER.has(run, CompleteList));
    fixture.release();
    let Some(WatchUpdate::Snapshot(rows)) = updates.next().await else {
        panic!("no snapshot");
    };
    RECORDER.mark(run, SnapshotReady);
    validate_pods(case, &rows).unwrap();
    let times = RECORDER.finish(run, &[FirstResponse, CompleteList, SnapshotReady]);
    assert_eq!(times.unwrap().len(), 3);
    drop((updates, backend));
    io.shutdown();
}
