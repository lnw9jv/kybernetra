mod common;

use std::sync::Arc;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, WindowOptions,
};
use kybernetra::catalog::Resource;
use kybernetra::events::ObjectEvent;
use kybernetra::session::{CatalogState, DetailState, Failure, ListState, Row, Skipped};
use kybernetra::topology::{Kind, ObjectRef, Relation};
use kybernetra_app::chrome::place;
use kybernetra_app::shell::{Shell, catalog_note, failure_message, list_message, stale_banner};
use kybernetra_cluster::mock::{MockCluster, MockConnector, demo};
use kybernetra_cluster::settings::Store;
use kybernetra_cluster::{ContextEntry, Source};

fn kind(group: &str, plural: &str, namespaced: bool) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: plural.into(),
        singular: plural.into(),
        plural: plural.into(),
        short_names: vec![],
        namespaced,
    }
}

fn rows(names: &[&str]) -> Vec<Row> {
    names
        .iter()
        .map(|name| Row {
            name: (*name).into(),
            namespace: Some("ns".into()),
            uid: format!("uid-{name}"),
            ..Default::default()
        })
        .collect()
}

/// A cluster with deployments, configmaps, and one kind of its own.
fn cluster(
    own_group: &str,
    own_plural: &str,
    deployments: &[&str],
    configmaps: &[&str],
) -> MockCluster {
    let cluster = MockCluster::new(vec![
        kind("apps", "deployments", true),
        kind("", "configmaps", true),
        kind(own_group, own_plural, true),
    ]);
    cluster.set_clock(common::RECEIVED);
    cluster.set_rows("apps", "deployments", rows(deployments));
    cluster.set_rows("", "configmaps", rows(configmaps));
    cluster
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

struct Setup {
    shell: Entity<Shell>,
    cx: VisualTestContext,
    a: MockCluster,
    b: MockCluster,
}

/// Two clusters, `a` and `b`, with different catalogs and rows. Nothing is chosen yet.
async fn open_ab(cx: &mut TestAppContext) -> Setup {
    let a = cluster("a.example", "alphas", &["a-one", "a-two"], &["a-cm"]);
    let b = cluster("b.example", "betas", &["b-one"], &["b-cm"]);
    let (ea, eb) = (entry("a", Source::Demo), entry("b", Source::Demo));
    let mut connector = MockConnector::new();
    connector.add(&ea, a.clone());
    connector.add(&eb, b.clone());
    let (shell, cx) = common::open_with(cx, vec![ea, eb], Arc::new(connector)).await;
    Setup { shell, cx, a, b }
}

impl Setup {
    fn choose(&mut self, index: usize) {
        self.shell.update_in(&mut self.cx, |shell, window, cx| {
            shell.choose_context(index, window, cx)
        });
    }

    fn park(&mut self) {
        self.cx.run_until_parked();
    }

    fn status(&self) -> String {
        self.shell.read_with(&self.cx, |shell, _| {
            let place = place(shell.session());
            let say = |part: Option<String>| part.unwrap_or_else(|| "\u{2014}".into());
            format!(
                "Cluster {}   Namespace {}   View {}",
                say(place.context),
                say(place.namespace),
                say(place.kind)
            )
        })
    }

    /// Names of the rows when the list is `Ready`.
    fn ready_rows(&self) -> Option<Vec<String>> {
        self.shell
            .read_with(&self.cx, |shell, _| match shell.session().list() {
                ListState::Ready(rows) => Some(rows.iter().map(|r| r.name.clone()).collect()),
                _ => None,
            })
    }

    fn message(&self) -> Option<String> {
        self.shell
            .read_with(&self.cx, |shell, _| list_message(shell.session()))
    }

    fn banner(&self) -> Option<String> {
        self.shell.read_with(&self.cx, |shell, _| {
            stale_banner(shell.session(), common::now)
        })
    }

    fn picker_is_open(&self) -> bool {
        self.shell
            .read_with(&self.cx, |shell, _| shell.picker().is_some())
    }

    fn highlight(&self) -> Option<usize> {
        self.shell
            .read_with(&self.cx, |shell, _| shell.highlighted_context())
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not on screen"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.park();
    }

    fn catalog_plurals(&self) -> Option<Vec<String>> {
        self.shell
            .read_with(&self.cx, |shell, _| match shell.session().catalog() {
                CatalogState::Ready(items) => {
                    Some(items.iter().map(|r| r.plural.clone()).collect())
                }
                _ => None,
            })
    }

    fn open_picker_plurals(&mut self) -> Option<Vec<String>> {
        self.cx.update(|window, cx| {
            let handle = self.shell.read(cx).table_focus().clone();
            handle.focus(window, cx);
        });
        self.cx.simulate_keystrokes(":");
        self.shell.read_with(&self.cx, |shell, _| {
            shell
                .picker()
                .map(|picker| picker.matches().iter().map(|r| r.plural.clone()).collect())
        })
    }
}

fn strings(items: &[&str]) -> Option<Vec<String>> {
    Some(items.iter().map(|s| s.to_string()).collect())
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn selector_shows_before_any_connection(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;

    assert!(s.cx.debug_bounds("context-selector").is_some());
    assert!(s.cx.debug_bounds("context-0").is_some());
    assert!(s.cx.debug_bounds("context-1").is_some());
    assert_eq!((s.a.connects(), s.b.connects()), (0, 0));
    assert_eq!(
        s.status(),
        "Cluster \u{2014}   Namespace \u{2014}   View \u{2014}"
    );
    let navigation = s
        .shell
        .read_with(&s.cx, |shell, _| shell.navigation().cloned());
    assert!(navigation.is_none());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn choosing_a_context_lists_its_rows(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();

    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));
    assert_eq!(
        s.catalog_plurals(),
        strings(&["deployments", "configmaps", "alphas"])
    );
    assert!(
        s.status()
            .starts_with("Cluster a (demo)   Namespace ns   View deployments")
    );
    assert!(
        s.cx.debug_bounds("context-selector").is_none(),
        "the selector gives way to the view"
    );
}

#[gpui_kit::test]
async fn delayed_a_then_b_never_shows_a(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let g1 = s.a.hold();
    s.choose(0);
    s.park();
    assert_eq!(s.a.active_requests(), 1, "a's gated discovery is running");

    s.choose(1);
    s.park();
    g1.release();
    s.park();

    assert_eq!(
        s.catalog_plurals(),
        strings(&["deployments", "configmaps", "betas"])
    );
    assert_eq!(s.ready_rows(), strings(&["b-one"]));
    assert!(s.status().starts_with("Cluster b (demo)"));
    let plurals = s.open_picker_plurals().expect("picker opens");
    assert!(plurals.contains(&"betas".to_string()));
    assert!(
        !plurals.contains(&"alphas".to_string()),
        "a's kind leaked: {plurals:?}"
    );
}

#[gpui_kit::test]
async fn switching_back_to_a_ignores_first_visit(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let g1 = s.a.hold();
    s.choose(0);
    s.park();
    assert_eq!(s.a.active_requests(), 1);

    s.choose(1);
    s.choose(0); // no gate this time
    s.park();
    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));
    assert!(s.status().starts_with("Cluster a (demo)"));
    assert_eq!(s.a.active_requests(), 1, "only the second visit's watch");

    g1.release();
    s.park();
    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));
    assert_eq!(
        s.catalog_plurals(),
        strings(&["deployments", "configmaps", "alphas"])
    );
    assert_eq!(s.a.active_requests(), 1);
}

#[gpui_kit::test]
async fn reselecting_the_current_kind_keeps_the_watch(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();
    assert_eq!(s.a.active_requests(), 1);

    let selected = s.shell.read_with(&s.cx, |shell, _| {
        shell.navigation().unwrap().selected.clone()
    });
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(selected, cx));
    s.park();
    assert_eq!(s.a.active_requests(), 1);
    assert_eq!(
        s.ready_rows(),
        strings(&["a-one", "a-two"]),
        "rows stay, no reload"
    );

    s.a.set_rows("apps", "deployments", rows(&["a-new"]));
    s.park();
    assert_eq!(
        s.ready_rows(),
        strings(&["a-new"]),
        "the watch is still live"
    );
}

#[gpui_kit::test]
async fn changing_kind_moves_the_watch(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();

    let configmaps = kind("", "configmaps", true);
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(configmaps, cx));
    s.park();

    assert_eq!(s.ready_rows(), strings(&["a-cm"]));
    assert_eq!(
        s.a.active_requests(),
        1,
        "one watch: the old kind's was released"
    );
    s.a.set_rows("apps", "deployments", rows(&["ignored"]));
    s.park();
    assert_eq!(s.ready_rows(), strings(&["a-cm"]));
}

#[gpui_kit::test]
async fn old_watch_is_closed_after_switch(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();
    assert_eq!(s.a.active_requests(), 1);

    s.choose(1);
    s.park();
    assert_eq!(s.a.active_requests(), 0);

    s.a.set_rows("apps", "deployments", rows(&["late"]));
    s.park();
    assert_eq!(s.ready_rows(), strings(&["b-one"]));
}

#[gpui_kit::test]
async fn picker_waits_for_catalog(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let gate = s.a.hold();
    s.choose(0);
    s.park();

    assert_eq!(s.open_picker_plurals(), None, "no catalog yet");

    gate.release();
    s.park();
    assert!(
        s.open_picker_plurals().is_some(),
        "opens once the catalog is ready"
    );
}

#[gpui_kit::test]
async fn in_flight_discovery_is_released_on_switch(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let _gate = s.a.hold();
    s.choose(0);
    s.park();
    assert_eq!(s.a.active_requests(), 1);

    s.choose(1);
    s.park();
    assert_eq!(s.a.active_requests(), 0);
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn clicking_a_context_connects_to_it(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let row = s.cx.debug_bounds("context-1").expect("context row");
    s.cx.simulate_click(row.center(), Modifiers::none());
    s.park();

    assert_eq!((s.a.connects(), s.b.connects()), (0, 1));
    assert_eq!(s.ready_rows(), strings(&["b-one"]));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn lookalike_contexts_stay_distinct(cx: &mut TestAppContext) {
    let first = cluster("a.example", "alphas", &["first-one"], &[]);
    let second = cluster("b.example", "betas", &["second-one"], &[]);
    let demo = entry("staging", Source::Demo);
    let lookalike = entry("staging (demo)", Source::Kubeconfig);
    assert_ne!(demo.label(), lookalike.label());
    let mut connector = MockConnector::new();
    connector.add(&demo, first.clone());
    connector.add(&lookalike, second.clone());
    let (shell, mut cx) = common::open_with(cx, vec![demo, lookalike], Arc::new(connector)).await;

    assert!(cx.debug_bounds("context-0").is_some());
    let row = cx.debug_bounds("context-1").expect("second context row");
    cx.simulate_click(row.center(), Modifiers::none());
    cx.run_until_parked();

    assert_eq!((first.connects(), second.connects()), (0, 1));
    let names = shell.read_with(&cx, |shell, _| match shell.session().list() {
        ListState::Ready(rows) => rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
        other => panic!("expected rows, got {other:?}"),
    });
    assert_eq!(names, ["second-one"]);
}

#[gpui_kit::test]
async fn old_watch_closes_even_if_the_new_context_never_finishes(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();
    assert_eq!(s.a.active_requests(), 1);

    let _gate = s.b.hold(); // b's discovery never completes
    s.choose(1);
    s.park();

    assert_eq!(
        s.a.active_requests(),
        0,
        "a's watch is released at the switch"
    );
    assert_eq!(s.b.active_requests(), 1);
    assert_eq!(s.ready_rows(), None);
}

#[gpui_kit::test]
async fn committing_the_current_kind_in_the_picker_is_remembered(cx: &mut TestAppContext) {
    // `a` has configmaps; `b` only has deployments.
    let a = cluster("a.example", "alphas", &["a-one"], &["a-cm"]);
    let b = MockCluster::new(vec![kind("apps", "deployments", true)]);
    b.set_rows("apps", "deployments", rows(&["b-one"]));
    let (ea, eb) = (entry("a", Source::Demo), entry("b", Source::Demo));
    let mut connector = MockConnector::new();
    connector.add(&ea, a.clone());
    connector.add(&eb, b.clone());
    let (shell, cx) = common::open_with(cx, vec![ea, eb], Arc::new(connector)).await;
    let mut s = Setup { shell, cx, a, b };

    s.choose(0);
    s.park();
    let configmaps = kind("", "configmaps", true);
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(configmaps, cx));
    s.choose(1);
    s.park();
    assert_eq!(
        s.ready_rows(),
        strings(&["b-one"]),
        "b falls back to deployments"
    );

    // Picking deployments again changes nothing on screen, but it is a choice.
    s.open_picker_plurals().expect("picker opens");
    s.cx.simulate_input("deploy");
    s.cx.simulate_keystrokes("enter");
    s.choose(0);
    s.park();

    let selected = s.shell.read_with(&s.cx, |shell, _| {
        shell.navigation().unwrap().selected.plural.clone()
    });
    assert_eq!(selected, "deployments");
}

#[gpui_kit::test]
async fn status_line_names_the_namespace_while_connecting(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let gate = s.a.hold();
    s.choose(0);
    s.park();

    assert_eq!(s.ready_rows(), None, "still connecting");
    assert_eq!(
        s.status(),
        "Cluster a (demo)   Namespace ns   View \u{2014}"
    );

    gate.release();
    s.park();
    assert!(s.status().ends_with("View deployments"));
}

#[gpui_kit::test]
async fn escaping_the_picker_does_not_remember_the_current_kind(cx: &mut TestAppContext) {
    // `a` has configmaps; `b` only has deployments.
    let a = cluster("a.example", "alphas", &["a-one"], &["a-cm"]);
    let b = MockCluster::new(vec![kind("apps", "deployments", true)]);
    b.set_rows("apps", "deployments", rows(&["b-one"]));
    let (ea, eb) = (entry("a", Source::Demo), entry("b", Source::Demo));
    let mut connector = MockConnector::new();
    connector.add(&ea, a.clone());
    connector.add(&eb, b.clone());
    let (shell, cx) = common::open_with(cx, vec![ea, eb], Arc::new(connector)).await;
    let mut s = Setup { shell, cx, a, b };

    s.choose(0);
    s.park();
    let configmaps = kind("", "configmaps", true);
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(configmaps, cx));
    s.choose(1);
    s.park();
    assert_eq!(s.ready_rows(), strings(&["b-one"]), "b shows deployments");

    // Typing a match and cancelling is not a choice.
    s.open_picker_plurals().expect("picker opens");
    s.cx.simulate_input("deploy");
    s.cx.simulate_keystrokes("escape");
    s.choose(0);
    s.park();

    let selected = s.shell.read_with(&s.cx, |shell, _| {
        shell.navigation().unwrap().selected.plural.clone()
    });
    assert_eq!(
        selected, "configmaps",
        "the earlier pick is still remembered"
    );
}

#[gpui_kit::test]
async fn loading_then_empty_are_distinct(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let gate = s.a.hold();
    s.choose(0);
    s.park();
    assert_eq!(s.message().as_deref(), Some("Loading\u{2026}"));

    gate.release();
    s.park();
    assert_eq!(s.message(), None, "rows are showing");

    // `alphas` has no rows.
    let alphas = kind("a.example", "alphas", true);
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(alphas, cx));
    s.park();
    assert_eq!(s.message().as_deref(), Some("No resources"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn forbidden_kind_shows_access_denied(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.a.forbid("", "configmaps");
    s.choose(0);
    s.park();
    let configmaps = kind("", "configmaps", true);
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(configmaps, cx));
    s.park();

    let message = s.message().expect("a failure message");
    assert!(message.starts_with("Access denied"), "{message}");
    assert!(s.has("retry-button") && s.has("switch-context-button"));
    // The sidebar stays, so another kind is one click away.
    assert!(s.has("kind-deployments"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn unauthorized_then_retry_connects(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.a.reject_auth(1);
    s.choose(0);
    s.park();

    let message = s.message().expect("a failure message");
    assert!(message.starts_with("Authentication failed"), "{message}");
    assert_eq!(s.a.connects(), 1);

    s.click("retry-button");
    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));
    assert_eq!(s.a.connects(), 2);
    assert!(!s.has("retry-button"), "the failure is gone");
}

/// A Demo `staging` and a Kubeconfig entry literally named `staging (demo)`
/// have different sources. Returns the window and both clusters, `x` then `y`.
async fn lookalikes(cx: &mut TestAppContext) -> (Setup, MockCluster, MockCluster) {
    let x = cluster("x.example", "xs", &["x-one"], &[]);
    let y = cluster("y.example", "ys", &["y-one"], &[]);
    let demo = entry("staging", Source::Demo);
    let lookalike = entry("staging (demo)", Source::Kubeconfig);
    assert_ne!(demo.label(), lookalike.label());
    let mut connector = MockConnector::new();
    connector.add(&demo, x.clone());
    connector.add(&lookalike, y.clone());
    let (shell, cx) = common::open_with(cx, vec![demo, lookalike], Arc::new(connector)).await;
    let s = Setup {
        shell,
        cx,
        a: x.clone(),
        b: y.clone(),
    };
    (s, x, y)
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn retry_reconnects_the_first_of_two_lookalikes(cx: &mut TestAppContext) {
    let (mut s, x, y) = lookalikes(cx).await;
    x.reject_auth(1);
    s.click("context-0");
    assert!(s.message().unwrap().starts_with("Authentication failed"));

    s.click("retry-button");
    assert_eq!((x.connects(), y.connects()), (2, 0));
    assert_eq!(s.ready_rows(), strings(&["x-one"]));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn retry_reconnects_the_second_of_two_lookalikes(cx: &mut TestAppContext) {
    let (mut s, x, y) = lookalikes(cx).await;
    y.reject_auth(1);
    s.click("context-1");
    assert!(s.message().unwrap().starts_with("Authentication failed"));

    s.click("retry-button");
    assert_eq!((x.connects(), y.connects()), (0, 2));
    assert!(
        s.status()
            .starts_with("Cluster staging (demo) (kubeconfig)   ")
    );
    assert_eq!(s.ready_rows(), strings(&["y-one"]));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn disconnect_keeps_rows_with_banner_then_recovers(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();
    assert!(!s.has("stale-banner"));

    s.a.disconnect("apps", "deployments", "connection reset");
    s.park();
    assert!(s.has("stale-banner"));
    assert_eq!(
        s.banner().as_deref(),
        Some(
            "Disconnected: connection reset. Last data received 14:05. \
             Showing last known rows; reconnecting\u{2026}"
        )
    );
    assert!(s.has("row-a-one") && s.has("row-a-two"), "old rows stay");
    assert_eq!(s.message(), None);

    s.a.set_rows("apps", "deployments", rows(&["a-new"]));
    s.park();
    assert!(!s.has("stale-banner"));
    assert!(s.has("row-a-new") && !s.has("row-a-one"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn selector_works_from_the_keyboard(cx: &mut TestAppContext) {
    // No click and no focus call from the test: the shell must focus itself.
    let mut s = open_ab(cx).await;
    assert_eq!(s.highlight(), Some(0));

    s.cx.simulate_keystrokes("down up down");
    assert_eq!(s.highlight(), Some(1));
    assert_eq!((s.a.connects(), s.b.connects()), (0, 0), "highlight only");
    s.cx.simulate_keystrokes("down");
    assert_eq!(s.highlight(), Some(1), "stops at the last row");

    s.cx.simulate_keystrokes("enter");
    s.park();
    assert_eq!((s.a.connects(), s.b.connects()), (0, 1));
    assert_eq!(s.ready_rows(), strings(&["b-one"]));

    // The menu starts on the context in use.
    s.cx.simulate_keystrokes("cmd-k");
    s.cx.simulate_keystrokes("up enter");
    s.park();
    assert_eq!((s.a.connects(), s.b.connects()), (1, 1));
    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn colon_on_the_selector_opens_nothing(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.cx.simulate_keystrokes(":");
    s.park();

    assert!(!s.picker_is_open());
    assert!(s.has("context-selector"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn empty_selector_ignores_enter(cx: &mut TestAppContext) {
    let (shell, cx) = common::open_with(cx, vec![], Arc::new(MockConnector::new())).await;
    let mut s = Setup {
        shell,
        cx,
        a: MockCluster::new(vec![]),
        b: MockCluster::new(vec![]),
    };
    assert_eq!(s.highlight(), None);

    s.cx.simulate_keystrokes("down up enter");
    s.park();

    assert_eq!(s.highlight(), None);
    assert!(s.has("context-selector"));
    let target = s
        .shell
        .read_with(&s.cx, |shell, _| shell.session().target().cloned());
    assert!(target.is_none());
}

#[gpui_kit::test]
async fn choosing_by_keyboard_returns_focus_to_the_view(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.cx.simulate_keystrokes("enter");
    s.park();
    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));

    s.cx.simulate_keystrokes(":");
    assert!(s.picker_is_open(), "`:` works without a click");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn choosing_by_click_returns_focus_to_the_view(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.click("context-0");
    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));

    s.cx.simulate_keystrokes(":");
    assert!(s.picker_is_open(), "`:` works without a second click");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn cmd_k_works_while_connecting_and_releases_the_request(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let _gate = s.a.hold(); // a's discovery never finishes
    s.cx.simulate_keystrokes("enter");
    s.park();
    assert_eq!(s.a.active_requests(), 1, "discovery has started");

    s.cx.simulate_keystrokes("cmd-k");
    s.park();
    assert!(s.has("context-menu"));
    assert_eq!(s.a.active_requests(), 1, "looking changes nothing");
    s.cx.simulate_keystrokes("down enter");
    s.park();

    assert!(!s.has("context-menu"));
    assert_eq!(s.a.active_requests(), 0);
    assert_eq!(s.ready_rows(), strings(&["b-one"]));
}

/// Otherwise a context that cannot be reached would be a dead end.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_failed_context_can_be_left(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.a.reject_auth(1);
    s.choose(0);
    s.park();

    s.click("switch-context-button");
    assert!(s.has("context-menu"));
    s.click("menu-context-1");

    assert!(!s.has("retry-button"));
    assert_eq!(s.ready_rows(), strings(&["b-one"]));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn disconnect_before_any_rows_does_not_promise_old_rows(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();
    // `alphas` has no rows, so the watch drops with nothing to keep.
    let alphas = kind("a.example", "alphas", true);
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(alphas, cx));
    s.park();
    s.a.disconnect("a.example", "alphas", "connection reset");
    s.park();

    assert!(s.has("stale-banner"));
    assert_eq!(
        s.banner().as_deref(),
        Some("Disconnected: connection reset. Last data received 14:05. Reconnecting\u{2026}")
    );
}

#[gpui_kit::test]
async fn cmd_r_retries_like_the_button(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.a.reject_auth(1);
    s.choose(0);
    s.park();
    assert!(s.message().unwrap().starts_with("Authentication failed"));

    s.cx.simulate_keystrokes("cmd-r");
    s.park();

    assert_eq!(s.a.connects(), 2);
    assert_eq!(s.ready_rows(), strings(&["a-one", "a-two"]));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn keyboard_works_after_the_switch_context_button(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.a.reject_auth(1);
    s.choose(0);
    s.park();
    s.click("switch-context-button");

    s.cx.simulate_keystrokes("down enter");
    s.park();

    assert_eq!((s.a.connects(), s.b.connects()), (1, 1));
    assert_eq!(s.ready_rows(), strings(&["b-one"]));
}

#[gpui_kit::test]
async fn remembered_service_falls_back_when_absent(cx: &mut TestAppContext) {
    let a = MockCluster::new(vec![
        kind("apps", "deployments", true),
        kind("", "services", true),
    ]);
    a.set_rows("apps", "deployments", rows(&["a-one"]));
    a.set_rows("", "services", rows(&["a-svc"]));
    let b = cluster("b.example", "betas", &["b-one"], &["b-cm"]);
    let (ea, eb) = (entry("a", Source::Demo), entry("b", Source::Demo));
    let mut connector = MockConnector::new();
    connector.add(&ea, a.clone());
    connector.add(&eb, b.clone());
    let (shell, cx) = common::open_with(cx, vec![ea, eb], Arc::new(connector)).await;
    let mut s = Setup { shell, cx, a, b };

    // A fresh session prefers apps/deployments.
    s.choose(0);
    s.park();
    assert_eq!(s.ready_rows(), strings(&["a-one"]));

    // A remembered kind wins when the next cluster has it.
    s.shell.update(&mut s.cx, |shell, cx| {
        shell.select(kind("", "services", true), cx)
    });
    s.park();
    assert_eq!(s.ready_rows(), strings(&["a-svc"]));
    s.choose(0);
    s.park();
    assert_eq!(s.ready_rows(), strings(&["a-svc"]), "remembered kind kept");

    // B has no services: fall back to Deployments.
    s.cx.simulate_keystrokes("cmd-k");
    s.park();
    s.cx.simulate_keystrokes("down enter");
    s.park();
    assert_eq!(s.ready_rows(), strings(&["b-one"]));
    assert!(
        s.status().contains("View deployments"),
        "fell back from services: {}",
        s.status()
    );
}

// ---- object detail through the shell ---------------------------------------

struct Demo {
    shell: Entity<Shell>,
    cx: VisualTestContext,
    cluster: MockCluster,
}

/// The demo `staging` context, chosen, showing Deployments.
async fn staging(cx: &mut TestAppContext) -> Demo {
    let (contexts, connector) = demo();
    let cluster = connector.cluster(&contexts[0]).expect("staging cluster");
    let (shell, mut cx) = common::open_with(cx, contexts, Arc::new(connector)).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    Demo { shell, cx, cluster }
}

impl Demo {
    fn row(&self, name: &str) -> ObjectRef {
        self.shell.read_with(&self.cx, |shell, _| {
            let ListState::Ready(rows) = shell.session().list() else {
                panic!("rows not loaded")
            };
            let row = rows.iter().find(|r| r.name == name).expect("row");
            shell.session().object_ref(row).expect("object ref")
        })
    }

    fn origin(&self) -> kybernetra::session::Ticket {
        self.shell
            .read_with(&self.cx, |shell, _| shell.origin().expect("origin"))
    }

    fn shown(&self) -> kybernetra::session::DetailTicket {
        self.shell.read_with(&self.cx, |shell, _| {
            shell.session().shown_detail().expect("shown")
        })
    }

    fn open(&mut self, source: ObjectRef) {
        let origin = self.origin();
        self.shell.update(&mut self.cx, |shell, cx| {
            shell.open_object(origin, source, cx)
        });
        self.cx.run_until_parked();
    }

    /// The first link of the snapshot on screen, with its relation.
    fn first_link(&self) -> (Relation, ObjectRef) {
        self.shell.read_with(&self.cx, |shell, _| {
            let Some(DetailState::Ready { branches, .. }) = shell.session().detail() else {
                panic!("no detail: {:?}", shell.session().detail())
            };
            branches
                .iter()
                .find_map(|b| b.links.first().map(|l| (b.relation, l.target.clone())))
                .expect("a link")
        })
    }

    fn selected(&self) -> String {
        self.shell.read_with(&self.cx, |shell, _| {
            shell.navigation().unwrap().selected.plural.clone()
        })
    }

    fn detail_source(&self) -> Option<String> {
        self.shell.read_with(&self.cx, |shell, _| {
            shell.session().detail().map(|d| d.source().name.clone())
        })
    }

    /// The reasons of the Events on screen; none without a panel.
    fn reasons(&self) -> Vec<String> {
        self.shell.read_with(&self.cx, |shell, _| {
            let Some(DetailState::Ready { snapshot, .. }) = shell.session().detail() else {
                return vec![];
            };
            let events = snapshot.events.newest.iter();
            events.map(|e| e.reason.clone()).collect()
        })
    }

    fn claim_evidence(&self) -> Option<String> {
        self.shell.read_with(&self.cx, |shell, _| {
            let panel = kybernetra_app::topology::panel(shell.session())?;
            panel.body.into_iter().find_map(|item| match item {
                kybernetra_app::topology::Item::Link {
                    target, evidence, ..
                } if target.name == "ledger-data" => Some(evidence),
                _ => None,
            })
        })
    }

    fn ready(&self) -> bool {
        self.shell.read_with(&self.cx, |shell, _| {
            matches!(shell.session().detail(), Some(DetailState::Ready { .. }))
        })
    }
}

fn event(reason: &str) -> Vec<ObjectEvent> {
    vec![ObjectEvent {
        name: "e.1".into(),
        kind: "Normal".into(),
        reason: reason.into(),
        message: "synthetic".into(),
        source: "kubelet".into(),
        container: None,
        first: None,
        last: Some(1),
        count: 1,
    }]
}

#[gpui_kit::test]
async fn opening_a_row_reads_it_and_links_follow_with_the_table(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    d.open(checkout);
    assert!(d.ready());
    assert_eq!(
        d.cluster.active_requests(),
        1,
        "only the table watch remains"
    );

    let (origin, shown, (relation, target)) = (d.origin(), d.shown(), d.first_link());
    d.shell.update(&mut d.cx, |shell, cx| {
        shell.follow_link(origin, shown, relation, target, cx)
    });
    d.cx.run_until_parked();
    assert_eq!(d.selected(), "replicasets", "the table follows the link");
    assert_eq!(d.detail_source().as_deref(), Some("checkout-7d9f"));
    assert!(d.ready());
    assert_eq!(d.cluster.active_requests(), 1);
}

#[gpui_kit::test]
async fn back_discards_late_detail_failure(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    d.cluster.set_events(&checkout.uid, event("Before"));
    d.open(checkout.clone());
    assert_eq!(d.reasons(), ["Before"]);
    let (origin, shown, (relation, target)) = (d.origin(), d.shown(), d.first_link());

    // The ReplicaSet read is held, then Back leaves before it answers.
    let gate = d.cluster.hold_topology();
    d.cluster.set_facts(Kind::ReplicaSet, vec![]); // the held read would say Missing
    d.shell.update(&mut d.cx, |shell, cx| {
        shell.follow_link(origin, shown, relation, target, cx)
    });
    d.cx.run_until_parked();
    assert_eq!(d.cluster.active_requests(), 2, "watch plus the held read");
    assert_eq!(d.selected(), "replicasets");
    assert!(d.reasons().is_empty(), "nothing old while loading");
    d.cluster.set_events(&checkout.uid, event("After"));

    let closed = d
        .shell
        .update(&mut d.cx, |shell, cx| shell.back(origin, cx));
    assert!(closed.is_none(), "an earlier object exists");
    d.cx.run_until_parked();
    assert_eq!(d.selected(), "deployments");
    assert_eq!(d.detail_source().as_deref(), Some("checkout"));
    assert_eq!(
        d.cluster.active_requests(),
        1,
        "the held read was cancelled"
    );

    gate.release();
    d.cx.run_until_parked();
    assert!(d.ready(), "a late answer changes nothing");
    assert_eq!(d.detail_source().as_deref(), Some("checkout"));
    assert_eq!(d.reasons(), ["After"], "read again");
    assert_eq!(d.selected(), "deployments");
}

#[gpui_kit::test]
async fn rejected_clicks_issue_no_backend_calls(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    d.open(checkout.clone());
    let (origin, stale, (relation, target)) = (d.origin(), d.shown(), d.first_link());
    let reads = |d: &Demo| {
        [Kind::Deployment, Kind::ReplicaSet, Kind::Pod].map(|k| d.cluster.topology_reads(k))
    };

    d.shell
        .update(&mut d.cx, |shell, cx| shell.refresh_detail(origin, cx));
    d.cx.run_until_parked();
    let before = reads(&d);

    // A link from before the refresh, a wrong origin, and a row not listed.
    d.shell.update(&mut d.cx, |shell, cx| {
        shell.follow_link(origin, stale, relation, target, cx)
    });
    let pending = d
        .shell
        .read_with(&d.cx, |s, _| s.session().pending_detail());
    assert!(pending.is_none(), "a rejected click starts no read");
    let mut ghost = checkout.clone();
    ghost.name = "ghost".into();
    ghost.uid = "uid-ghost".into();
    d.shell
        .update(&mut d.cx, |shell, cx| shell.open_object(origin, ghost, cx));
    d.cx.run_until_parked();

    assert_eq!(reads(&d), before, "nothing was requested");
    assert_eq!(d.selected(), "deployments");
    assert_eq!(d.detail_source().as_deref(), Some("checkout"));
    assert_eq!(d.cluster.active_requests(), 1);
}

#[gpui_kit::test]
async fn another_context_and_back_rejects_old_origin_and_releases_reads(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    let old_origin = d.origin();
    let gate = d.cluster.hold_topology();
    d.open(checkout.clone());
    assert_eq!(d.cluster.active_requests(), 2, "watch plus the held read");

    // Everything for the context is released.
    d.shell.update_in(&mut d.cx, |shell, window, cx| {
        shell.choose_context(1, window, cx)
    });
    d.cx.run_until_parked();
    assert_eq!(d.cluster.active_requests(), 0);
    gate.release();
    d.cx.run_until_parked();
    assert!(
        d.shell
            .read_with(&d.cx, |s, _| s.session().detail().is_none())
    );

    // A → A again: identical object fields, but the old origin is rejected.
    d.shell.update_in(&mut d.cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    d.cx.run_until_parked();
    assert_ne!(d.origin(), old_origin);
    d.shell.update(&mut d.cx, |shell, cx| {
        shell.open_object(old_origin, checkout, cx)
    });
    d.cx.run_until_parked();
    assert!(d.detail_source().is_none());
    assert_eq!(d.cluster.active_requests(), 1);
}

#[gpui_kit::test]
async fn a_removed_object_ends_its_read_and_shows_gone(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    d.open(checkout);
    assert!(d.ready());

    d.cluster.set_rows(
        "apps",
        "deployments",
        vec![Row {
            name: "ledger".into(),
            namespace: Some("payments".into()),
            uid: "ledger.deployments.apps".into(),
            ..Default::default()
        }],
    );
    d.cx.run_until_parked();
    assert!(d.shell.read_with(&d.cx, |s, _| matches!(
        s.session().detail(),
        Some(DetailState::Gone(_))
    )));
    assert!(
        d.shell
            .read_with(&d.cx, |s, _| s.session().shown_detail().is_none())
    );
}

#[gpui_kit::test]
async fn a_removal_while_loading_cancels_the_read_and_ignores_its_answer(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    let gate = d.cluster.hold_topology();
    d.open(checkout);
    assert_eq!(d.cluster.active_requests(), 2, "watch plus the held read");

    d.cluster.set_rows(
        "apps",
        "deployments",
        vec![Row {
            name: "ledger".into(),
            namespace: Some("payments".into()),
            uid: "ledger.deployments.apps".into(),
            ..Default::default()
        }],
    );
    d.cx.run_until_parked();
    assert!(d.shell.read_with(&d.cx, |s, _| matches!(
        s.session().detail(),
        Some(DetailState::Gone(_))
    )));
    assert_eq!(d.cluster.active_requests(), 1, "the read was cancelled");

    gate.release();
    d.cx.run_until_parked();
    assert!(!d.ready(), "a late answer brings no links back");
}

#[gpui_kit::test]
async fn back_with_no_history_closes_the_panel_and_cancels_a_running_read(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    let origin = d.origin();
    let gate = d.cluster.hold_topology();
    d.open(checkout.clone());
    assert_eq!(d.cluster.active_requests(), 2, "watch plus the held read");

    let closed = d
        .shell
        .update(&mut d.cx, |shell, cx| shell.back(origin, cx));
    assert_eq!(closed, Some(checkout), "the row to focus again");
    d.cx.run_until_parked();
    assert!(d.detail_source().is_none());
    assert_eq!(d.cluster.active_requests(), 1, "the read was cancelled");

    gate.release();
    d.cx.run_until_parked();
    assert!(
        d.detail_source().is_none(),
        "a dismissed panel stays dismissed"
    );
}

#[gpui_kit::test]
async fn picker_cancel_keeps_the_detail_and_picker_commit_ends_it(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    d.open(checkout);
    assert!(d.ready());

    d.cx.update(|window, cx| {
        let handle = d.shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
    d.cx.simulate_keystrokes(":");
    d.cx.simulate_input("cm");
    d.cx.simulate_keystrokes("escape");
    assert!(d.ready(), "cancelling the picker keeps the panel");
    assert_eq!(d.selected(), "deployments");

    d.cx.simulate_keystrokes(":");
    d.cx.simulate_input("cm");
    d.cx.simulate_keystrokes("enter");
    d.cx.run_until_parked();
    assert_eq!(d.selected(), "configmaps");
    assert!(
        d.detail_source().is_none(),
        "unrelated navigation ends the trail"
    );
    assert_eq!(d.cluster.active_requests(), 1);
}

#[test]
fn a_config_failure_is_not_called_a_network_problem() {
    let config = failure_message(&Failure::Config("no kubeconfig loaded".into()));
    assert_eq!(config, "Configuration error: no kubeconfig loaded");
    let network = failure_message(&Failure::Disconnected("eof".into()));
    assert!(network.starts_with("Cannot reach cluster"), "{network}");
}

#[gpui_kit::test]
async fn a_watch_is_scoped_to_the_chosen_namespace(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.choose(0);
    s.park();
    for (resource, expected) in [
        (kind("", "configmaps", true), Some("ns".to_string())),
        (kind("", "nodes", false), None),
    ] {
        let plural = resource.plural.clone();
        s.shell
            .update(&mut s.cx, |shell, cx| shell.select(resource, cx));
        s.park();
        assert_eq!(
            s.a.watches().last(),
            Some(&(plural, expected)),
            "the namespace follows the kind's scope"
        );
    }
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn skipped_api_groups_are_named_in_the_table_and_the_picker(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    s.a.skip_groups(Skipped {
        forbidden: 2,
        unavailable: 1,
    });
    s.choose(0);
    s.park();

    assert!(s.has("catalog-note"));
    let note = s
        .shell
        .read_with(&s.cx, |shell, _| catalog_note(shell.session()));
    assert_eq!(
        note.as_deref(),
        Some(
            "Some API groups could not be fully read (2 access denied, 1 unavailable); \
             some kinds may be missing"
        )
    );

    // A kind that is not there is not taken for one that does not exist.
    s.cx.simulate_keystrokes(":");
    s.cx.simulate_input("zzz");
    assert!(s.has("picker-empty"));

    // Another context starts with a clean catalog.
    s.cx.simulate_keystrokes("escape");
    s.choose(1);
    s.park();
    assert!(!s.has("catalog-note"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_notice_is_shown_above_the_contexts(cx: &mut TestAppContext) {
    let (contexts, connector) = demo();
    let (_shell, mut cx) = common::open_with_notice(
        cx,
        contexts,
        Arc::new(connector),
        Some("$KUBECONFIG ignored. Configuration error: the kubeconfig could not be read"),
    )
    .await;
    assert!(cx.debug_bounds("selector-notice").is_some());
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn there_is_no_notice_unless_something_was_ignored(cx: &mut TestAppContext) {
    let (contexts, connector) = demo();
    let (_shell, mut cx) = common::open_with(cx, contexts, Arc::new(connector)).await;
    assert!(cx.debug_bounds("selector-notice").is_none());
}

#[gpui_kit::test]
async fn rows_of_another_namespace_are_not_shown(cx: &mut TestAppContext) {
    let mut s = open_ab(cx).await;
    let mut elsewhere = rows(&["theirs"]);
    elsewhere[0].namespace = Some("elsewhere".into());
    let mut mixed = rows(&["mine"]);
    mixed.extend(elsewhere);
    s.a.set_rows("", "configmaps", mixed);
    s.choose(0);
    s.park();
    let configmaps = kind("", "configmaps", true);
    s.shell
        .update(&mut s.cx, |shell, cx| shell.select(configmaps, cx));
    s.park();

    assert_eq!(s.ready_rows(), strings(&["mine"]));
}

/// The test window reports a light system. That a later change is followed
/// cannot be simulated from outside GPUI.
#[gpui_kit::test]
async fn a_new_window_takes_the_system_appearance(cx: &mut TestAppContext) {
    cx.update(|cx| {
        kybernetra_app::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
    });
    let task = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| {
                Shell::new(
                    window,
                    cx,
                    vec![],
                    Arc::new(MockConnector::new()),
                    Store::temp(),
                )
            })
        })
    });
    task.await.expect("window opens");

    cx.update(|cx| assert!(!Theme::global(cx).mode.is_dark()));
}

#[gpui_kit::test]
async fn a_pod_left_while_loading_shows_no_events(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    d.shell
        .update(&mut d.cx, |shell, cx| shell.select(pods(), cx));
    d.cx.run_until_parked();
    let (a, b) = (d.row("checkout-7d9f-abcde"), d.row("ledger-5c4b-fghij"));
    d.cluster.set_events(&a.uid, event("OfA"));
    d.cluster.set_events(&b.uid, event("OfB"));
    d.open(a.clone());
    assert_eq!(d.reasons(), ["OfA"], "it has one to show");

    let gate = d.cluster.hold_topology();
    d.open(a);
    assert_eq!(d.cluster.active_requests(), 2, "watch plus the held read");
    d.open(b);
    assert_eq!(d.reasons(), ["OfB"]);
    gate.release();
    d.cx.run_until_parked();
    assert_eq!(d.reasons(), ["OfB"]);
    assert_eq!(d.cluster.active_requests(), 1);
}

fn pods() -> Resource {
    Resource {
        kind: "Pod".into(),
        singular: "pod".into(),
        ..kind("", "pods", true)
    }
}

/// Two clusters made from one manifest can hold the same names, and here even
/// the same UIDs.
#[gpui_kit::test]
async fn events_do_not_cross_contexts(cx: &mut TestAppContext) {
    let staging = || {
        let (contexts, connector) = demo();
        connector.cluster(&contexts[0]).expect("staging cluster")
    };
    let (first, second) = (staging(), staging());
    let contexts = ["first", "second"].map(|name| ContextEntry {
        namespace: "payments".into(),
        ..entry(name, Source::Demo)
    });
    let mut connector = MockConnector::new();
    connector.add(&contexts[0], first.clone());
    connector.add(&contexts[1], second.clone());
    let (shell, cx) = common::open_with(cx, contexts.into(), Arc::new(connector)).await;
    let mut d = Demo {
        shell,
        cx,
        cluster: first.clone(),
    };
    let choose = |d: &mut Demo, index| {
        d.shell.update_in(&mut d.cx, |shell, window, cx| {
            shell.choose_context(index, window, cx)
        });
        d.cx.run_until_parked();
    };
    choose(&mut d, 0);
    let checkout = d.row("checkout");
    first.set_events(&checkout.uid, event("FromFirst"));
    second.set_events(&checkout.uid, event("FromSecond"));
    d.open(checkout.clone());
    assert_eq!(d.reasons(), ["FromFirst"]);

    let gate = first.hold_topology();
    d.open(checkout.clone());
    assert_eq!(first.active_requests(), 2, "watch plus the held read");
    choose(&mut d, 1);
    gate.release();
    d.cx.run_until_parked();
    assert!(d.detail_source().is_none());
    let same = d.row("checkout");
    assert_eq!(same.uid, checkout.uid);
    d.open(same);
    assert_eq!(d.reasons(), ["FromSecond"]);
}

#[gpui_kit::test]
async fn claims_do_not_cross_contexts(cx: &mut TestAppContext) {
    let staging = || {
        let (contexts, connector) = demo();
        connector.cluster(&contexts[0]).expect("staging cluster")
    };
    let (first, second) = (staging(), staging());
    let contexts = ["first", "second"].map(|name| ContextEntry {
        namespace: "payments".into(),
        ..entry(name, Source::Demo)
    });
    let mut connector = MockConnector::new();
    connector.add(&contexts[0], first.clone());
    connector.add(&contexts[1], second.clone());
    let (shell, cx) = common::open_with(cx, contexts.into(), Arc::new(connector)).await;
    let mut d = Demo {
        shell,
        cx,
        cluster: first.clone(),
    };
    let choose = |d: &mut Demo, index| {
        d.shell.update_in(&mut d.cx, |shell, window, cx| {
            shell.choose_context(index, window, cx)
        });
        d.cx.run_until_parked();
    };
    choose(&mut d, 0);
    d.shell
        .update(&mut d.cx, |shell, cx| shell.select(pods(), cx));
    d.cx.run_until_parked();
    let ledger = d.row("ledger-5c4b-fghij");
    d.open(ledger.clone());
    assert_eq!(
        d.claim_evidence().as_deref(),
        Some("Bound, used at /var/lib/ledger")
    );

    let gate = first.hold_topology();
    d.open(ledger);
    assert_eq!(first.active_requests(), 2, "watch plus the held read");
    choose(&mut d, 1);
    gate.release();
    d.cx.run_until_parked();
    assert!(d.detail_source().is_none());
    assert_eq!(d.claim_evidence(), None);
    choose(&mut d, 0);
    assert!(d.detail_source().is_none());
    assert_eq!(d.claim_evidence(), None);
}

#[gpui_kit::test]
async fn a_held_health_read_released_after_a_context_change_shows_nothing(cx: &mut TestAppContext) {
    let mut d = staging(cx).await;
    let checkout = d.row("checkout");
    d.open(checkout.clone());
    let health = d.shell.read_with(&d.cx, |shell, _| {
        kybernetra_app::topology::panel(shell.session()).map(|panel| panel.body)
    });
    assert!(
        health.as_ref().is_some_and(|body| body.first()
            == Some(&kybernetra_app::topology::Item::Heading(
                "Pod health".into()
            ))),
        "health is shown before the held read"
    );

    let gate = d.cluster.hold_topology();
    d.open(checkout);
    assert_eq!(d.cluster.active_requests(), 2, "watch plus the held read");
    d.shell.update_in(&mut d.cx, |shell, window, cx| {
        shell.choose_context(1, window, cx)
    });
    d.cx.run_until_parked();
    gate.release();
    d.cx.run_until_parked();

    assert!(d.detail_source().is_none());
    assert!(
        d.shell
            .read_with(&d.cx, |shell, _| kybernetra_app::topology::panel(
                shell.session()
            )
            .is_none()),
        "the old context's health never appears"
    );
}
