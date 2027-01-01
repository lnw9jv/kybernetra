mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::{
    Entity, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use kybernetra::catalog::Resource;
use kybernetra::session::{CatalogState, ListState};
use kybernetra::topology::{Kind, ObjectRef, Relation};
use kybernetra_app::shell::Shell;
use kybernetra_app::topology::{Item, panel};
use kybernetra_cluster::mock::{MockCluster, MockConnector};
use kybernetra_cluster::{ContextEntry, Source};

fn entry(name: &str) -> ContextEntry {
    ContextEntry {
        name: name.into(),
        cluster: name.into(),
        namespace: "payments".into(),
        source: Source::Demo,
        current: false,
    }
}

fn kind(group: &str, kind: &str, plural: &str) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: plural.into(),
        short_names: vec![],
        namespaced: true,
    }
}

/// Deployments plus 79 custom kinds, so the picker and the sidebar overflow.
fn many_kinds() -> Vec<Resource> {
    let mut catalog = vec![kind("apps", "Deployment", "deployments")];
    catalog.extend((0..79).map(|i| {
        kind(
            // Built in, so that the sidebar starts with all of them open.
            "batch",
            &format!("Widget{i:02}"),
            &format!("widget{i:02}s"),
        )
    }));
    catalog
}

fn inside(cx: &mut VisualTestContext, inner: &'static str, outer: &'static str) -> bool {
    let viewport = cx.debug_bounds(outer).expect("viewport");
    let Some(item) = cx.debug_bounds(inner) else {
        return false;
    };
    item.top() >= viewport.top() && item.bottom() <= viewport.bottom()
}

async fn open_many(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    open_catalog(cx, many_kinds()).await
}

async fn open_catalog(
    cx: &mut TestAppContext,
    catalog: Vec<Resource>,
) -> (Entity<Shell>, VisualTestContext) {
    let context = entry("big");
    let mut connector = MockConnector::new();
    connector.add(&context, MockCluster::new(catalog));
    let (shell, mut cx) = common::open_with(cx, vec![context], Arc::new(connector)).await;
    shell.update_in(&mut cx, |shell, window, cx| {
        shell.choose_context(0, window, cx)
    });
    cx.run_until_parked();
    (shell, cx)
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_selector_scrolls_to_a_highlight_below_the_fold(cx: &mut TestAppContext) {
    let contexts: Vec<_> = (0..80).map(|i| entry(&format!("ctx-{i:02}"))).collect();
    let (shell, mut cx) = common::open_with(cx, contexts, Arc::new(MockConnector::new())).await;
    assert!(inside(&mut cx, "context-0", "contexts"));
    assert!(cx.debug_bounds("context-70").is_some(), "laid out");
    assert!(
        !inside(&mut cx, "context-70", "contexts"),
        "70 starts below"
    );

    for _ in 0..70 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();

    assert_eq!(
        shell.read_with(&cx, |s, _| s.highlighted_context()),
        Some(70)
    );
    assert!(
        inside(&mut cx, "context-70", "contexts"),
        "Enter would connect to a visible row"
    );

    for _ in 0..70 {
        cx.simulate_keystrokes("up");
    }
    cx.run_until_parked();
    assert!(inside(&mut cx, "context-0", "contexts"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_picker_scrolls_to_its_highlight(cx: &mut TestAppContext) {
    let (shell, mut cx) = open_many(cx).await;
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
    cx.simulate_keystrokes(":");
    assert!(shell.read_with(&cx, |s, _| s.picker().is_some()));
    assert!(cx.debug_bounds("suggestion-0").unwrap().size.height >= px(24.));
    assert!(cx.debug_bounds("suggestion-70").is_some(), "laid out");
    assert!(!inside(&mut cx, "suggestion-70", "suggestions"));

    for _ in 0..70 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();

    assert!(inside(&mut cx, "suggestion-70", "suggestions"));
    // A new query starts at the top again.
    cx.simulate_input("widget");
    cx.run_until_parked();
    assert!(inside(&mut cx, "suggestion-0", "suggestions"));

    // So does a picker opened again after being scrolled and cancelled.
    for _ in 0..70 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    assert!(!inside(&mut cx, "suggestion-0", "suggestions"));
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes(":");
    cx.run_until_parked();
    assert!(inside(&mut cx, "suggestion-0", "suggestions"));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_sidebar_scrolls_when_there_are_many_kinds(cx: &mut TestAppContext) {
    let (_shell, mut cx) = open_many(cx).await;
    let sidebar = cx.debug_bounds("sidebar").expect("sidebar");
    assert!(
        cx.debug_bounds("kind-widget78s").is_some(),
        "the row is laid out, just below the fold"
    );
    assert!(!inside(&mut cx, "kind-widget78s", "sidebar"));

    cx.simulate_event(ScrollEvent {
        position: sidebar.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-5000.))),
        ..Default::default()
    });
    cx.run_until_parked();

    assert!(inside(&mut cx, "kind-widget78s", "sidebar"));
}

fn services(
    shell: &Entity<Shell>,
    cx: &VisualTestContext,
    n: usize,
) -> Vec<kybernetra::topology::Facts> {
    let service = shell.read_with(cx, |s, _| {
        let CatalogState::Ready(items) = s.session().catalog() else {
            panic!("no catalog")
        };
        items
            .iter()
            .find(|r| r.plural == "services")
            .expect("services")
            .clone()
    });
    (0..n)
        .map(|i| {
            let name = format!("svc-{i:02}");
            kybernetra::topology::Facts {
                object: ObjectRef {
                    resource: service.clone(),
                    namespace: "payments".into(),
                    name,
                    uid: format!("svc-uid-{i:02}"),
                },
                labels: BTreeMap::new(),
                owners: vec![],
                pod: None,
                service_selector: Some(BTreeMap::from([(
                    "app".to_string(),
                    "checkout".to_string(),
                )])),
                endpoint: None,
                claim: None,
            }
        })
        .collect()
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn refresh_brings_the_highlighted_link_back_into_view(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let many = services(&shell, &cx, 60);
    cluster.set_facts(Kind::Service, many);
    // The checkout Pod, selected by 60 Services.
    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("no catalog")
        };
        let pods = items
            .iter()
            .find(|r| r.plural == "pods")
            .expect("pods")
            .clone();
        shell.select(pods, cx);
    });
    cx.run_until_parked();
    let source = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        s.session().object_ref(&rows[0]).expect("ref")
    });
    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        shell.open_object(origin, source, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = shell.read(cx).details_focus().clone();
        handle.focus(window, cx);
    });

    // Walk to the last link.
    for _ in 0..80 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    let last = shell.read_with(&cx, |s, _| {
        panel(s.session())
            .expect("panel")
            .body
            .into_iter()
            .rev()
            .find_map(|item| match item {
                Item::Link {
                    relation, label, ..
                } => Some((relation, label)),
                _ => None,
            })
    });
    let (relation, label) = last.expect("a link");
    let prefix = match relation {
        Relation::OwnedBy => "owner",
        _ => "link",
    };
    let last: &'static str = Box::leak(format!("{prefix}-{label}").into_boxed_str());
    assert!(
        inside(&mut cx, last, "details-items"),
        "the arrows scrolled to it"
    );

    // The user wheels away, then refreshes: the link they would open returns.
    let items = cx.debug_bounds("details-items").expect("items");
    cx.simulate_event(ScrollEvent {
        position: items.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(5000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(
        !inside(&mut cx, last, "details-items"),
        "the wheel moved away"
    );

    cx.simulate_keystrokes("r");
    cx.run_until_parked();

    assert!(
        inside(&mut cx, last, "details-items"),
        "Enter would follow a visible link"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_picker_list_ends_inside_a_short_window(cx: &mut TestAppContext) {
    let (shell, mut cx) = open_many(cx).await;
    cx.simulate_resize(size(px(900.), px(300.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
    cx.simulate_keystrokes(":");
    for _ in 0..70 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();

    let window_height = cx.update(|window, _| window.viewport_size().height);
    let list = cx.debug_bounds("suggestions").expect("list");
    let row = cx.debug_bounds("suggestion-70").expect("row");
    assert!(
        list.bottom() <= window_height,
        "list {list:?} in {window_height:?}"
    );
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "the highlight {row:?} is outside its list {list:?}"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn shrinking_the_window_keeps_the_highlighted_suggestion_in_view(cx: &mut TestAppContext) {
    let (shell, mut cx) = open_many(cx).await;
    cx.simulate_resize(size(px(900.), px(750.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
    cx.simulate_keystrokes(":");
    for _ in 0..70 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    assert!(
        inside(&mut cx, "suggestion-70", "suggestions"),
        "visible while tall"
    );

    // The picker stays open while the window gets short.
    cx.simulate_resize(size(px(900.), px(300.)));
    cx.run_until_parked();

    assert!(shell.read_with(&cx, |s, _| s.picker().is_some()));
    assert!(
        inside(&mut cx, "suggestion-70", "suggestions"),
        "Enter would open a suggestion the user cannot see"
    );
    let picker = cx.debug_bounds("picker").unwrap();
    assert!(
        picker.top() >= px(0.) && picker.bottom() <= px(300.),
        "{picker:?}"
    );
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_picker_stays_inside_a_narrow_window(cx: &mut TestAppContext) {
    let (shell, mut cx) = open_many(cx).await;
    cx.simulate_resize(size(px(500.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
    cx.simulate_keystrokes(":");
    cx.run_until_parked();

    let width = cx.update(|window, _| window.viewport_size().width);
    let picker = cx.debug_bounds("picker").expect("picker");
    let row = cx.debug_bounds("suggestion-0").expect("row");
    assert!(
        picker.left() >= px(0.) && picker.right() <= width,
        "picker {picker:?} in width {width:?}"
    );
    assert!(row.right() <= width, "the group column is cut off: {row:?}");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn long_api_groups_stay_inside_the_picker(cx: &mut TestAppContext) {
    // Same plural in many long groups: each label carries its group and the
    // side columns must not push anything past the picker.
    let mut catalog = vec![kind("apps", "Deployment", "deployments")];
    catalog.extend((0..4).map(|i| {
        kind(
            &format!("monitoring.production.platform.example.region{i}.com"),
            "Widget",
            "widgets",
        )
    }));
    let (shell, mut cx) = open_catalog(cx, catalog).await;
    cx.simulate_resize(size(px(500.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
    cx.simulate_keystrokes(":");
    cx.run_until_parked();

    let picker = cx.debug_bounds("picker").expect("picker");
    for part in [
        "suggestion-label-1",
        "suggestion-api-1",
        "suggestion-label-4",
        "suggestion-api-4",
    ] {
        let bounds = cx.debug_bounds(part).expect(part);
        assert!(
            bounds.right() <= picker.right(),
            "{part} {bounds:?} leaves the picker {picker:?}"
        );
    }
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_shared_alias_shows_each_long_group_in_the_picker(cx: &mut TestAppContext) {
    let alias = |group: &str, kind_name: &str, plural: &str| Resource {
        short_names: vec!["wd".into()],
        ..kind(group, kind_name, plural)
    };
    let catalog = vec![
        kind("apps", "Deployment", "deployments"),
        alias(
            "monitoring.production.region1.example.com",
            "Widget",
            "widgets",
        ),
        alias(
            "monitoring.production.region2.example.com",
            "Workload",
            "workloads",
        ),
    ];
    let (shell, mut cx) = open_catalog(cx, catalog).await;
    cx.simulate_resize(size(px(500.), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });
    cx.simulate_keystrokes(":");
    cx.simulate_input("wd");
    cx.run_until_parked();

    // Both rows carry their group in the label, which wraps onto a second line.
    let plain = cx
        .debug_bounds("suggestion-api-0")
        .expect("api column")
        .size
        .height;
    for label in ["suggestion-label-0", "suggestion-label-1"] {
        let bounds = cx.debug_bounds(label).expect(label);
        assert!(
            bounds.size.height > plain,
            "{label} {bounds:?} did not wrap its group onto a second line"
        );
    }
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn long_context_names_stay_inside_the_selector(cx: &mut TestAppContext) {
    // EKS uses the whole ARN for both, and two differ only at the end.
    let contexts: Vec<_> = ["production", "staging"]
        .map(|env| {
            let arn = format!("arn:aws:eks:ap-southeast-1:123456789012:cluster/payments-{env}");
            ContextEntry {
                current: true,
                ..entry(&arn)
            }
        })
        .into();
    let (_shell, mut cx) = common::open_with(cx, contexts, Arc::new(MockConnector::new())).await;
    cx.simulate_resize(size(px(900.), px(600.)));
    cx.run_until_parked();

    let row = cx.debug_bounds("context-0").expect("row");
    let current = cx.debug_bounds("context-current-0").expect("marker");
    let name = cx.debug_bounds("context-name-0").expect("name");
    assert!(row.right() <= px(900.), "{row:?} leaves the window");
    assert!(
        current.right() <= row.right(),
        "{current:?} leaves the row {row:?}"
    );
    // Wrapped, not cut: the end is what tells two contexts apart.
    assert!(name.size.width > px(100.), "{name:?}");
    assert!(
        name.size.height > current.size.height,
        "{name:?} did not wrap"
    );
}

/// Everything here happens before a frame is drawn, so only the reset itself
/// can bring the offset back: a read fast enough never draws "Loading…".
#[gpui_kit::test]
async fn another_object_starts_at_the_top_of_the_details(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    let many = services(&shell, &cx, 60);
    cluster.set_facts(Kind::Service, many);
    shell.update(&mut cx, |shell, cx| {
        let CatalogState::Ready(items) = shell.session().catalog() else {
            panic!("no catalog")
        };
        let pods = items.iter().find(|r| r.plural == "pods").expect("pods");
        shell.select(pods.clone(), cx);
    });
    cx.run_until_parked();
    let source = shell.read_with(&cx, |s, _| {
        let ListState::Ready(rows) = s.session().list() else {
            panic!("no rows")
        };
        s.session().object_ref(&rows[0]).expect("ref")
    });
    let scrolled = |shell: &Shell| {
        let scroll = shell.details_scroll();
        scroll.set_offset(point(px(0.), px(-500.)));
    };

    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        scrolled(shell);
        shell.open_object(origin, source, cx);
        assert_eq!(shell.details_scroll().offset().y, px(0.), "opened");
    });
    cx.run_until_parked();

    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        let snapshot = shell.session().shown_detail().expect("snapshot");
        let links = kybernetra_app::topology::links(shell.session().detail().expect("panel"));
        scrolled(shell);
        shell.follow_link(origin, snapshot, links[0].0, links[0].1.clone(), cx);
        assert_eq!(shell.details_scroll().offset().y, px(0.), "followed");
    });
    cx.run_until_parked();

    shell.update(&mut cx, |shell, cx| {
        let origin = shell.origin().expect("origin");
        scrolled(shell);
        shell.back(origin, cx);
        assert_eq!(shell.details_scroll().offset().y, px(0.), "back");
    });
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_sidebar_scrolls_to_a_kind_chosen_elsewhere(cx: &mut TestAppContext) {
    let (shell, mut cx) = open_many(cx).await;
    assert!(
        !inside(&mut cx, "kind-widget70s", "sidebar"),
        "starts below"
    );
    cx.update(|window, cx| {
        let handle = shell.read(cx).table_focus().clone();
        handle.focus(window, cx);
    });

    cx.simulate_keystrokes(":");
    cx.simulate_input("widget70");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(inside(&mut cx, "kind-widget70s", "sidebar"));
}
