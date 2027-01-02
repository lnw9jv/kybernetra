#![allow(dead_code)] // each test crate uses a different subset

use std::sync::Arc;

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use jiff::tz::{TimeZone, offset};
use jiff::{Timestamp, ZonedDateTime};
use kybernetra::cluster::{Access, Identity};
use kybernetra::columns::{Column, Extra};
use kybernetra::session::Row;
use kybernetra_app::shell::Shell;
use kybernetra_cluster::mock;
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{Connector, ContextEntry};

/// When the lists of the mock clusters arrive: 2026-12-31 14:05 at +07:00, 25 minutes
/// before [`now`]. No text may depend on the clock of the machine.
pub const RECEIVED: i64 = 1_798_700_700;

/// 2026-12-31 14:30 at +07:00.
pub fn now() -> ZonedDateTime {
    let at = Timestamp::from_second(RECEIVED + 25 * 60).expect("a time");
    at.to_zoned_datetime(TimeZone::fixed(offset(7)))
}

/// Makes `identity`'s cluster writable in `store`.
pub fn seed_writable(store: &Store, identity: &Identity) {
    let seen = match store.access(None, identity) {
        Access::ReadOnly(seen) => seen,
        other => panic!("expected read-only before opening, got {other:?}"),
    };
    match store.turn_read_only_off(None, seen.as_ref(), identity) {
        Ok(Access::Writable(_)) => {}
        other => panic!("expected writable, got {other:?}"),
    }
}

/// A temporary store with both demo clusters writable.
pub fn writable_demo_store() -> Store {
    let store = Store::temp();
    for name in ["staging", "mock-slow"] {
        seed_writable(&store, &mock::demo_identity(name));
    }
    store
}

/// Opens the shell the way `main.rs` does, without choosing a context, with a
/// fresh temporary settings store.
pub async fn open_with(
    cx: &mut TestAppContext,
    contexts: Vec<ContextEntry>,
    connector: Arc<dyn Connector>,
) -> (Entity<Shell>, VisualTestContext) {
    open_with_store(cx, contexts, connector, Store::temp()).await
}

/// [`open_with`] with the given settings store.
pub async fn open_with_store(
    cx: &mut TestAppContext,
    contexts: Vec<ContextEntry>,
    connector: Arc<dyn Connector>,
    store: Store,
) -> (Entity<Shell>, VisualTestContext) {
    open_with_store_notice(cx, contexts, connector, store, None).await
}

/// [`open_with`] for a shell that carries a notice above its contexts.
pub async fn open_with_notice(
    cx: &mut TestAppContext,
    contexts: Vec<ContextEntry>,
    connector: Arc<dyn Connector>,
    notice: Option<&str>,
) -> (Entity<Shell>, VisualTestContext) {
    open_with_store_notice(cx, contexts, connector, Store::temp(), notice).await
}

async fn open_with_store_notice(
    cx: &mut TestAppContext,
    contexts: Vec<ContextEntry>,
    connector: Arc<dyn Connector>,
    store: Store,
    notice: Option<&str>,
) -> (Entity<Shell>, VisualTestContext) {
    let notice = notice.map(str::to_owned);
    let task = cx.update(|cx| {
        kybernetra_app::init(cx);
        kybernetra_app::chrome::open_window(cx, |window, cx| {
            cx.new(|cx| {
                let shell = Shell::new(window, cx, contexts, connector, store);
                match notice {
                    Some(text) => shell.with_notice(text),
                    None => shell,
                }
            })
        })
    });
    let (window, shell) = task.await.expect("window opens");
    let mut cx = VisualTestContext::from_window(window, cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (shell, cx)
}

/// Opens with the demo contexts and chooses `staging`, so the shell starts in
/// staging / payments / Deployments with its rows loaded.
pub async fn open_shell(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, cx, _) = open_staging(cx).await;
    (shell, cx)
}

/// Like `open_shell`, also returning the staging cluster so tests can count
/// what the shell asked of it.
pub async fn open_staging(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    VisualTestContext,
    kybernetra_cluster::mock::MockCluster,
) {
    let (shell, cx, cluster, _store) = open_staging_with_store(cx).await;
    (shell, cx, cluster)
}

/// Like [`open_staging`], also returning the settings store it uses.
pub async fn open_staging_with_store(
    cx: &mut TestAppContext,
) -> (
    Entity<Shell>,
    VisualTestContext,
    kybernetra_cluster::mock::MockCluster,
    Store,
) {
    let (contexts, connector) = mock::demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    cluster.set_clock(RECEIVED);
    let store = Store::temp();
    seed_writable(&store, &mock::demo_identity("staging"));
    let (shell, mut cx) = open_with_store(cx, contexts, Arc::new(connector), store.clone()).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    (shell, cx, cluster, store)
}

/// An Event row as the server prints one, or without any columns.
pub fn event(name: &str, namespace: &str, kind: Option<&str>) -> Row {
    let extra = kind.map_or_else(Extra::default, |kind| Extra {
        columns: ["Last Seen", "Type", "Reason", "Object", "Message"]
            .map(|title| Column::new(title, false))
            .into(),
        cells: vec![
            "5m".into(),
            kind.into(),
            "BackOff".into(),
            format!("pod/{name}"),
            "synthetic message".into(),
        ],
    });
    Row {
        name: name.into(),
        namespace: Some(namespace.into()),
        uid: format!("uid-{namespace}-{name}"),
        created: Some(0),
        extra,
        ..Row::default()
    }
}

/// The `count`th click of a row of quick ones.
pub fn click_at(
    cx: &mut VisualTestContext,
    position: gpui_kit::Point<gpui_kit::Pixels>,
    count: usize,
) {
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position,
        click_count: count,
        button: gpui_kit::MouseButton::Left,
        ..Default::default()
    });
    cx.simulate_event(gpui_kit::MouseUpEvent {
        position,
        click_count: count,
        button: gpui_kit::MouseButton::Left,
        ..Default::default()
    });
    cx.run_until_parked();
}
