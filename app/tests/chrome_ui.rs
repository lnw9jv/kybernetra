//! What surrounds the views: where the user is, and which keys work.

mod common;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use kybernetra::catalog::Resource;
use kybernetra::health::Level;
use kybernetra::session::{Failure, Row, Session, Skipped, WatchUpdate};
use kybernetra_app::MIN_WINDOW;
use kybernetra_app::chrome::{Place, list_state, place, surface};
use kybernetra_app::shell::Shell;
use kybernetra_app::theme::{DARK, LIGHT};

fn kind(group: &str, kind: &str, namespaced: bool) -> Resource {
    Resource {
        group: group.into(),
        version: "v1".into(),
        kind: kind.into(),
        singular: kind.to_lowercase(),
        plural: format!("{}s", kind.to_lowercase()),
        short_names: vec![],
        namespaced,
    }
}

fn at(context: &str, namespace: Option<&str>, kind: Option<&str>) -> Place {
    Place {
        context: Some(context.into()),
        namespace: namespace.map(Into::into),
        kind: kind.map(Into::into),
    }
}

#[test]
fn place_tracks_scope() {
    let items = [
        kind("apps", "Deployment", true),
        kind("", "Node", false),
        kind("a.example", "Widget", true),
        kind("b.example", "Widget", true),
    ];
    let mut session = Session::default();
    assert_eq!(place(&session), Place::default());

    let ticket = session.choose_context("staging (demo)", "payments");
    assert_eq!(
        place(&session),
        at("staging (demo)", Some("payments"), None),
        "chosen, catalog not loaded yet: the namespace is already known"
    );
    session.apply_discovery(ticket, Ok(items.to_vec().into()), Skipped::default());
    assert_eq!(
        place(&session),
        at("staging (demo)", Some("payments"), Some("Deployments"))
    );
    session.select(items[1].clone());
    assert_eq!(place(&session), at("staging (demo)", None, Some("Nodes")));
    session.select(items[2].clone());
    assert_eq!(
        place(&session),
        at(
            "staging (demo)",
            Some("payments"),
            Some("Widgets (a.example)")
        )
    );
}

#[test]
fn list_state_has_a_word_for_each_state() {
    let start = || {
        let mut session = Session::default();
        let ticket = session.choose_context("a", "ns");
        (session, ticket)
    };
    let (mut session, ticket) = start();
    assert_eq!(list_state(&session), ("Connecting", Level::Neutral));
    let kinds = vec![kind("", "Pod", true)];
    let list = session
        .apply_discovery(ticket, Ok(kinds.into()), Skipped::default())
        .unwrap();
    assert_eq!(list_state(&session), ("Connecting", Level::Neutral));
    let refused = || Failure::Forbidden("no".into());
    for (update, expected) in [
        (
            WatchUpdate::Snapshot(vec![Row::default()]),
            ("Live", Level::Good),
        ),
        (
            WatchUpdate::Failed(Failure::Disconnected("x".into())),
            ("Reconnecting", Level::Warning),
        ),
        (
            WatchUpdate::WatchDenied("x".into()),
            ("Not updating", Level::Warning),
        ),
        (WatchUpdate::Failed(refused()), ("Failed", Level::Bad)),
    ] {
        session.apply_list(list, update);
        assert_eq!(list_state(&session), expected);
    }
    let (mut session, ticket) = start();
    session.apply_discovery(ticket, Err(refused()), Skipped::default());
    assert_eq!(list_state(&session), ("Failed", Level::Bad));
}

#[test]
fn the_surface_is_opaque_when_asked() {
    for palette in [&LIGHT, &DARK] {
        assert_eq!(surface(true, palette).a, 1.);
        assert_eq!(surface(false, palette).a, 0.76);
    }
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    for key in keys.split_whitespace() {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }
}

fn has(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_title_says_what_the_view_does_not(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = common::open_staging(cx).await;
    assert!(has(&mut cx, "title-namespace") && has(&mut cx, "title-state"));
    // To a Pod, its log and its YAML, then a terminal.
    keys(&mut cx, ": p o enter down enter l");
    assert!(has(&mut cx, "title-context") && !has(&mut cx, "title-state"));
    keys(&mut cx, "escape y");
    assert!(has(&mut cx, "title-context") && !has(&mut cx, "title-state"));
    keys(&mut cx, "escape t enter");
    assert!(has(&mut cx, "terminal"));
    assert!(!has(&mut cx, "title-context") && !has(&mut cx, "title-state"));
}

/// The keys the bar shows, without what they do.
fn bar(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    cx.update(|window, cx| {
        let keys = shell.read(cx).key_bar(window, cx);
        keys.iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>()
            .join(" ")
    })
}

#[gpui_kit::test]
async fn the_key_bar_lists_only_keys_that_work(cx: &mut TestAppContext) {
    let (contexts, connector) = kybernetra_cluster::mock::demo();
    let connector = std::sync::Arc::new(connector);
    let store = common::writable_demo_store();
    let (shell, mut cx) = common::open_with_store(cx, contexts, connector, store).await;
    let mut after = |press: &str, expected: &str| {
        keys(&mut cx, press);
        assert_eq!(bar(&shell, &mut cx), expected, "after {press:?}");
    };
    after("", "↑↓ ↵ ⌘Q");
    after("enter", "↑↓ / f s r : n ⌘L ⌘P ⌘K ⌘R"); // nothing highlighted yet
    after("down", "↑↓ ↵ y / f s c r : n ⌘L ⌘P ⌘K ⌘R");
    after("enter", "↑↓ y r esc ⌘W ⇥ : n ⌘L ⌘P ⌘K ⌘R"); // no logs of a Deployment
    after("down", "↑↓ ↵ y r esc ⌘W ⇥ : n ⌘L ⌘P ⌘K ⌘R");
    after("escape", "↑↓ ↵ y / f s c r : n ⌘L ⌘P ⌘K ⌘R");
    after("/", "↵ esc ⌘K ⌘R");
    after("x enter", "/ esc f s r : n ⌘L ⌘P ⌘K ⌘R"); // no match
    after("escape s", "↑↓ ↵ esc");
    after("escape", "↑↓ ↵ y / f s c r : n ⌘L ⌘P ⌘K ⌘R");
    after(":", "↑↓ ↵ esc");
    after("n o enter", "↑↓ / f s r : ⌘L ⌘P ⌘K ⌘R");
    after("down", "↑↓ y / f s c r : ⌘L ⌘P ⌘K ⌘R"); // Nodes do not open, and have no namespace
    after(": p o enter", "↑↓ / f s r : n ⌘L ⌘P ⌘K ⌘R");
    after("down enter", "↑↓ ⇞⇟ l t y r esc ⌘W ⇥ : n ⌘L ⌘P ⌘K ⌘R");
    after("tab", "↑↓ ↵ y / f s c r ⇥ ⌘W : n ⌘L ⌘P ⌘K ⌘R");
    after("tab l", "↑↓ ↵ esc"); // which container
    after("enter", "↑↓ ⇞⇟ ←→ End f p c r esc ⌘K ⌘R");
    after("escape y", "e r esc ⌘L ⌘K ⌘R");
    after("e", "⌘↵ esc ⌘L ⌘K ⌘R");
    after("escape escape t", "↑↓ ↵ esc");
    after("enter", "⌘C ⌘V ⌘↑↓ ⌘W ⌘1");
    after("cmd-1", "↑↓ ⇞⇟ l t y r esc ⌘W ⇥ : n ⌘L ⌘P ⌘K ⌘R ⌘2–9");
    after("t enter", "⌘C ⌘V ⌘↑↓ ⌘W ⌘1 ⌘⇧[ ]");
}

/// While there is nothing to scroll or choose, and after that failed.
#[gpui_kit::test]
async fn the_key_bar_leaves_out_what_has_nothing_to_act_on(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    keys(&mut cx, ": p o enter");
    keys(&mut cx, "down enter");
    let gone = || kybernetra::logs::LogEnd::Gone;
    for (press, failed) in [("l", "r esc ⌘K ⌘R"), ("t", "esc")] {
        let gate = cluster.hold_containers();
        keys(&mut cx, press);
        let loading = failed.trim_start_matches("r ");
        assert_eq!(bar(&shell, &mut cx), loading, "{press} loading");
        keys(&mut cx, "escape");
        drop(gate);
        cx.run_until_parked();
        cluster.fail_next_containers(gone());
        keys(&mut cx, press);
        assert_eq!(bar(&shell, &mut cx), failed, "{press} failed");
        keys(&mut cx, "escape");
    }
    keys(&mut cx, "t");
    keys(&mut cx, "enter");
    let lost = kybernetra::exec::ExecEvent::Ended(kybernetra::exec::ExecEnd::Lost);
    cluster.exec_say(0, lost);
    cx.run_until_parked();
    assert_eq!(bar(&shell, &mut cx), "⌘C ↵ ⌘↑↓ ⌘W ⌘1");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn everything_fits_the_smallest_window(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = common::open_staging(cx).await;
    cx.simulate_resize(MIN_WINDOW);
    // A Pod's details have the most.
    keys(&mut cx, ": p o enter down enter ?");
    for part in ["sidebar", "resource-table", "details", "key-hints"] {
        let bounds = cx.debug_bounds(part).expect(part);
        assert!(bounds.right() <= MIN_WINDOW.width, "{part}: {bounds:?}");
        assert!(bounds.bottom() <= MIN_WINDOW.height, "{part}: {bounds:?}");
    }
    let details = cx.debug_bounds("details").unwrap();
    assert!(cx.debug_bounds("resource-table").unwrap().right() <= details.left());
}

/// A shell would draw everything anew.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_message_does_not_resize_the_terminal(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = common::open_staging(cx).await;
    keys(&mut cx, ": p o enter down enter t enter");
    for (width, height) in [(800., 600.), (1400., 900.)] {
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(height)));
        cx.run_until_parked();
        let before = cx.debug_bounds("terminal").unwrap();
        keys(&mut cx, "cmd-w"); // asks first
        assert_eq!(cx.debug_bounds("terminal").unwrap(), before);
        keys(&mut cx, "a"); // takes it back
    }
}

#[gpui_kit::test]
async fn the_glass_can_be_taken_away(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    for opaque in [true, false] {
        shell.update_in(&mut cx, |shell, window, cx| {
            shell.set_opaque(opaque, window, cx)
        });
        cx.run_until_parked();
        let painted = cx.update(|window, _| {
            let size = window.viewport_size().scale(window.scale_factor());
            let quads = window.painted_quads().into_iter();
            quads
                .filter(|quad| quad.bounds.size == size)
                .map(|quad| quad.background)
                .collect::<Vec<_>>()
        });
        let expected = [&LIGHT, &DARK].map(|p| gpui_kit::Background::from(surface(opaque, p)));
        assert!(painted.iter().any(|p| expected.contains(p)), "{painted:?}");
    }
}

/// EKS names a context by its ARN, and operators name kinds at length.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn long_names_leave_the_title_bar_whole(cx: &mut TestAppContext) {
    let (mut contexts, demo) = kybernetra_cluster::mock::demo();
    let long = Resource {
        plural: "clusterwidemanagedcertificaterequests".into(),
        ..kind("a.example", "ClusterWideManagedCertificateRequest", true)
    };
    let cluster = kybernetra_cluster::mock::MockCluster::new(vec![long]);
    drop(demo);
    contexts.truncate(1);
    contexts[0].name = "arn:aws:eks:ap-southeast-1:123456789012:cluster/payments-production".into();
    contexts[0].namespace = "payments-production-with-a-name-of-fifty-five-characters".into();
    cluster.set_rows(
        "a.example",
        "clusterwidemanagedcertificaterequests",
        vec![Row {
            name: "one".into(),
            namespace: Some(contexts[0].namespace.clone()),
            uid: "u".into(),
            ..Default::default()
        }],
    );
    let mut connector = kybernetra_cluster::mock::MockConnector::new();
    connector.add(&contexts[0], cluster);
    let connector = std::sync::Arc::new(connector);
    let (_shell, mut cx) = common::open_with(cx, contexts, connector).await;
    cx.simulate_resize(MIN_WINDOW);
    keys(&mut cx, "enter");
    let right = |cx: &mut VisualTestContext, part: &'static str| {
        let bounds = cx.debug_bounds(part).expect(part);
        assert!(bounds.size.width > gpui_kit::px(20.), "{part}: {bounds:?}");
        bounds.right()
    };
    let state = cx.debug_bounds("title-state").unwrap();
    assert!(state.right() <= MIN_WINDOW.width, "{state:?}");
    assert!(right(&mut cx, "title-kind") <= state.left());
    keys(&mut cx, "down y");
    assert!(right(&mut cx, "title-context") < right(&mut cx, "title-namespace"));
    assert!(right(&mut cx, "title-kind") <= MIN_WINDOW.width);
}

/// Neither do anything before there is a list, or without one.
#[gpui_kit::test]
async fn without_a_list_the_key_bar_does_not_offer_one(cx: &mut TestAppContext) {
    let (contexts, connector) = kybernetra_cluster::mock::demo();
    let staging = connector.cluster(&contexts[0]).unwrap();
    staging.reject_auth(1);
    let connector = std::sync::Arc::new(connector);
    let (shell, mut cx) = common::open_with(cx, contexts, connector).await;
    keys(&mut cx, "enter");
    assert_eq!(bar(&shell, &mut cx), "⌘K ⌘R");
    keys(&mut cx, "cmd-r");
    assert_eq!(bar(&shell, &mut cx), "↑↓ / f s r : n ⌘L ⌘P ⌘K ⌘R");
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn asking_about_quitting_does_not_resize_the_terminal(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = common::open_staging(cx).await;
    keys(&mut cx, ": p o enter down enter t enter");
    let before = cx.debug_bounds("terminal").unwrap();
    keys(&mut cx, "cmd-q");
    assert!(has(&mut cx, "quit-warning"));
    assert_eq!(cx.debug_bounds("terminal").unwrap(), before);
}

/// How macOS reports it, and then the key coming up.
const ASK: &str = "shift-/->?";

fn ask(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(ASK);
    cx.simulate_event(gpui_kit::KeyUpEvent {
        keystroke: gpui_kit::Keystroke::parse("?").unwrap(),
    });
    cx.run_until_parked();
}

fn wait(cx: &mut VisualTestContext, seconds: f32) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs_f32(seconds));
    cx.run_until_parked();
}

/// They come when asked for, and go by themselves.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_keys_are_shown_for_a_while(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    let hints = |cx: &mut VisualTestContext| has(cx, "key-hints");
    assert!(!hints(&mut cx), "not unless asked for");
    let table = cx.debug_bounds("resource-table").unwrap();
    ask(&mut cx);
    assert!(hints(&mut cx));
    assert_eq!(
        cx.debug_bounds("resource-table").unwrap(),
        table,
        "nothing makes room for them"
    );
    wait(&mut cx, 4.5);
    assert!(hints(&mut cx), "time to read them");
    // They fade first.
    wait(&mut cx, 0.6);
    assert!(shell.read_with(&cx, |s, _| s.key_hints_leave()));
    wait(&mut cx, 1.);
    assert!(!hints(&mut cx));

    // Asked again they come again, and a second time they go at once.
    ask(&mut cx);
    assert!(hints(&mut cx));
    ask(&mut cx);
    wait(&mut cx, 1.);
    assert!(!hints(&mut cx));
    // The first showing must not cut a later one short.
    ask(&mut cx);
    wait(&mut cx, 3.);
    assert!(hints(&mut cx) && !shell.read_with(&cx, |s, _| s.key_hints_leave()));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_held_question_mark_does_not_flicker(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = common::open_staging(cx).await;
    for _ in 0..4 {
        cx.simulate_keystrokes(ASK);
        cx.run_until_parked();
        assert!(has(&mut cx, "key-hints"));
        assert!(!shell.read_with(&cx, |s, _| s.key_hints_leave()));
    }
}

/// Where text is typed it is text, and the button is there instead.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_question_mark_is_text_where_text_is_typed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    cluster.record_exec_input();
    let no_hints = |cx: &mut VisualTestContext| assert!(!has(cx, "key-hints"));
    keys(&mut cx, ":");
    ask(&mut cx);
    no_hints(&mut cx);
    keys(&mut cx, "escape down y");
    ask(&mut cx);
    assert!(has(&mut cx, "key-hints"), "there is nothing to type in");
    ask(&mut cx);
    wait(&mut cx, 1.);
    keys(&mut cx, "cmd-f");
    ask(&mut cx);
    no_hints(&mut cx);
    keys(&mut cx, "escape e");
    ask(&mut cx);
    no_hints(&mut cx);
    let text = shell.read_with(&cx, |s, cx| s.yaml_summary(cx).unwrap().text);
    assert!(text.contains('?'), "{text}");
    keys(&mut cx, "escape");
    cx.simulate_event(gpui_kit::KeyUpEvent {
        keystroke: gpui_kit::Keystroke::parse("escape").unwrap(),
    });
    keys(&mut cx, "escape escape");
    keys(&mut cx, ": p o enter down down enter t");
    ask(&mut cx);
    no_hints(&mut cx);
    assert_eq!(
        cluster.exec_input(0).unwrap().len(),
        2,
        "the size and the key"
    );
    let button = cx.debug_bounds("title-keys").unwrap().center();
    cx.simulate_click(button, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(has(&mut cx, "key-hints"));
    // The shell still has the keys.
    keys(&mut cx, "a");
    assert_eq!(cluster.exec_input(0).unwrap().len(), 3);
}

/// On a Thai keyboard Shift-/ writes another letter, and Shift-M writes `?`.
/// macOS tells what both would be with Cmd, which is from the English layout.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_thai_keyboard_can_ask_too(cx: &mut TestAppContext) {
    for press in ["?->\u{e26}", "shift-m->?"] {
        let (_shell, mut cx, _) = common::open_staging(cx).await;
        cx.simulate_keystrokes(press);
        cx.run_until_parked();
        assert!(has(&mut cx, "key-hints"), "{press}");
    }
}

/// Buttons keep their keys to themselves until pointed at.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_button_shows_its_key_under_the_pointer(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = common::open_staging(cx).await;
    keys(&mut cx, ": p o enter down enter");
    let quads = |cx: &mut VisualTestContext| cx.update(|window, _| window.painted_quads().len());
    for button in ["details-logs", "details-close"] {
        cx.simulate_mouse_move(
            gpui_kit::point(gpui_kit::px(1.), gpui_kit::px(1.)),
            None,
            gpui_kit::Modifiers::none(),
        );
        wait(&mut cx, 1.);
        let at = cx.debug_bounds(button).unwrap().center();
        cx.simulate_mouse_move(at, None, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        let before = quads(&mut cx);
        wait(&mut cx, 1.);
        assert!(quads(&mut cx) > before, "{button}: a tooltip came up");
    }
}

/// What a double click opens lies under its second half: that must not choose a
/// container, a row, or close more than one thing.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_second_half_of_a_double_click_does_nothing(cx: &mut TestAppContext) {
    let twice = |cx: &mut VisualTestContext, button: &'static str| {
        let at = cx.debug_bounds(button).expect(button).center();
        common::click_at(cx, at, 1);
        common::click_at(cx, at, 2);
    };
    for width in [800., 1_000., 1_200., 1_536.] {
        let (shell, mut cx, cluster) = common::open_staging(cx).await;
        let open =
            |cx: &VisualTestContext| shell.read_with(cx, |s, _| s.session().detail().is_some());
        keys(&mut cx, ": p o enter");
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(800.)));
        keys(&mut cx, "down enter");
        twice(&mut cx, "details-terminal");
        assert!(cluster.exec_requests().is_empty(), "{width}: nobody chose");
        keys(&mut cx, "escape l enter");
        twice(&mut cx, "logs-close");
        assert!(open(&cx), "{width}: only the log is closed");
        twice(&mut cx, "details-close");
        assert!(!open(&cx));
        keys(&mut cx, "y");
        twice(&mut cx, "yaml-close");
        assert!(!open(&cx), "{width}: no row was opened");
    }
}
