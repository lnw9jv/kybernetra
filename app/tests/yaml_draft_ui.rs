mod common;

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::diff::DiffFile;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use kybernetra::manifest::DraftError;
use kybernetra::session::Failure;
use kybernetra::topology::TopologyError;
use kybernetra_app::shell::Shell;
use kybernetra_app::yaml::{Stage, YamlSummary};
use kybernetra_cluster::mock::MockCluster;
use serde_json::json;

/// Presses and releases each key.
fn keys(cx: &mut VisualTestContext, keys: &'static str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        release(cx, key);
    }
}

/// As macOS tells it: no key-up while Cmd is down, only that Cmd went up.
fn release(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = gpui_kit::Keystroke::parse(key).unwrap();
    if keystroke.modifiers.platform {
        cx.simulate_modifiers_change(gpui_kit::Modifiers::none());
    } else {
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    }
}

fn view(shell: &Entity<Shell>, cx: &VisualTestContext) -> YamlSummary {
    shell
        .read_with(cx, |s, cx| s.yaml_summary(cx))
        .expect("the YAML view is open")
}

fn open(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, cx| s.yaml_summary(cx).is_some())
}

fn status(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    view(shell, cx).status.unwrap_or_default()
}

fn set(cluster: &MockCluster, kind: &str, data: serde_json::Value) {
    cluster.set_manifest(
        "",
        "configmaps",
        "checkout-config",
        json!({"apiVersion": "v1", "kind": kind, "data": data,
            "metadata": {"name": "checkout-config", "namespace": "payments"}}),
    );
}

/// `a: one` open as YAML.
async fn yaml(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = common::open_staging(cx).await;
    set(&cluster, "ConfigMap", json!({"a": "one"}));
    cx.simulate_keystrokes(":");
    cx.simulate_input("cm");
    keys(&mut cx, "enter down y");
    (shell, cx, cluster)
}

/// Replaces the whole draft.
fn write(cx: &mut VisualTestContext, text: &str) {
    keys(cx, "cmd-a");
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.into()));
    keys(cx, "cmd-v");
}

/// A draft of `a: two`.
async fn draft(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext, MockCluster) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    keys(&mut cx, "e");
    write(&mut cx, &text);
    (shell, cx, cluster)
}

#[gpui_kit::test]
async fn e_makes_a_draft_in_which_every_letter_is_text(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    let before = view(&shell, &cx).text;
    let reads = cluster.manifest_reads();
    keys(&mut cx, "e");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    keys(&mut cx, "cmd-a");
    cx.simulate_input("rven:yl");
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).text, "rven:yl");
    assert_eq!(cluster.manifest_reads(), reads);
    assert!(shell.read_with(&cx, |s, _| s.picker().is_none()));
    keys(&mut cx, "escape escape");
    let shown = view(&shell, &cx);
    assert_eq!((shown.stage, shown.text), (Stage::View, before));
}

#[gpui_kit::test]
async fn cmd_enter_shows_what_the_server_would_store(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    let shown = view(&shell, &cx);
    assert_eq!(shown.stage, Stage::Review);
    let diff = shown.diff.expect("a difference");
    assert!(diff.contains("-  a: one\n+  a: two\n"), "{diff}");
    assert!(shown.status.unwrap().contains("Nothing was saved"));
    assert_eq!(cluster.dry_runs(), 1);
    // Enter, and Cmd-Enter held down, do nothing more.
    keys(&mut cx, "cmd-enter enter cmd-enter");
    assert_eq!(cluster.dry_runs(), 1);
    keys(&mut cx, "escape");
    let shown = view(&shell, &cx);
    assert_eq!(shown.stage, Stage::Edit);
    assert!(shown.text.contains("a: two"), "the draft is kept");
    // The keys are back in the text.
    keys(&mut cx, "cmd-a x");
    assert_eq!(view(&shell, &cx).text, "x");
}

#[gpui_kit::test]
async fn an_unchanged_draft_changes_nothing_and_is_left_at_once(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = yaml(cx).await;
    keys(&mut cx, "e cmd-enter");
    let shown = view(&shell, &cx);
    assert_eq!(shown.diff, None);
    assert!(shown.status.unwrap().contains("change nothing"));
    keys(&mut cx, "escape escape");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    keys(&mut cx, "escape");
    assert!(!open(&shell, &cx));
}

#[gpui_kit::test]
async fn a_mistake_is_named_with_its_line_until_the_text_changes(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    write(&mut cx, "a: 1\nb: c: d\n");
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    let text = status(&shell, &cx);
    assert!(text.starts_with("Not sent. Line 2: "), "{text}");
    keys(&mut cx, "x");
    assert!(status(&shell, &cx).starts_with("Draft."));
}

#[gpui_kit::test]
async fn a_refusal_or_failure_returns_to_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let denied = Failure::Disconnected("HTTP 503".into());
    for (error, expected) in [
        (
            DraftError::Rejected("spec.x: unknown".into()),
            "The server refused it: spec.x: unknown",
        ),
        (
            DraftError::Read(TopologyError::Replaced),
            "Replaced: a different object now has this name",
        ),
        (
            DraftError::Read(TopologyError::Failure(denied)),
            "Cannot reach cluster: HTTP 503",
        ),
    ] {
        cluster.fail_next_dry_run(error);
        keys(&mut cx, "cmd-enter");
        assert_eq!(status(&shell, &cx), expected);
        let shown = view(&shell, &cx);
        assert_eq!(shown.stage, Stage::Edit);
        assert!(shown.text.contains("a: two"));
    }
}

#[gpui_kit::test]
async fn a_competing_edit_is_shown_and_the_draft_survives_it(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    set(&cluster, "ConfigMap", json!({"a": "one", "b": "theirs"}));
    keys(&mut cx, "cmd-enter");
    let diff = view(&shell, &cx).diff.expect("what they did");
    assert!(diff.contains("+  b: theirs"), "{diff}");
    assert!(!diff.contains("a: two"), "{diff}");
    // Going back and asking again gives the same answer.
    keys(&mut cx, "escape cmd-enter");
    assert!(view(&shell, &cx).diff.unwrap().contains("+  b: theirs"));
    // Going on compares the draft with the object as it is now, and shows that
    // it would undo their change.
    keys(&mut cx, "n");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert!(view(&shell, &cx).text.contains("a: two"));
    keys(&mut cx, "cmd-enter");
    let diff = view(&shell, &cx).diff.unwrap();
    assert!(
        diff.contains("+  a: two") && diff.contains("-  b: theirs"),
        "{diff}"
    );
}

/// Every way out warns first, and a warning does not count for another way.
#[gpui_kit::test]
async fn a_changed_draft_is_not_lost_at_the_first_press(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    for (key, name) in [
        ("cmd-k", "Cmd-K"),
        ("cmd-r", "Cmd-R"),
        ("escape", "Esc"),
        ("cmd-q", "Cmd-Q"),
        ("cmd-k", "Cmd-K"),
        ("escape", "Esc"),
    ] {
        keys(&mut cx, key);
        let text = status(&shell, &cx);
        let warning = format!("This draft has changes. {name}");
        assert!(text.starts_with(&warning), "{key}: {text}");
        assert!(view(&shell, &cx).text.contains("a: two"));
    }
    // Typing on takes the warning back.
    keys(&mut cx, "x escape");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    keys(&mut cx, "escape");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
}

#[gpui_kit::test]
async fn the_second_press_leaves(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter cmd-r");
    assert!(open(&shell, &cx), "a review holds the draft too");
    keys(&mut cx, "cmd-r");
    assert!(!open(&shell, &cx));
    keys(&mut cx, "down y e");
    write(&mut cx, "x");
    keys(&mut cx, "cmd-k cmd-k");
    assert!(!open(&shell, &cx));
    assert_eq!(cluster.active_requests(), 0);
}

/// A warning left over from a review would hide what comes next, and let a
/// single press discard the draft.
#[gpui_kit::test]
async fn a_warning_does_not_outlast_its_step(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    // Back to the draft.
    keys(&mut cx, "cmd-enter cmd-k escape");
    assert!(status(&shell, &cx).starts_with("Draft."));
    keys(&mut cx, "cmd-k");
    assert!(open(&shell, &cx), "warned anew");
    // An answer that arrives after the warning.
    for (error, expected) in [
        (None, "Dry run:"),
        (
            Some(DraftError::Rejected("no".into())),
            "The server refused it: no",
        ),
    ] {
        if let Some(error) = error {
            cluster.fail_next_dry_run(error);
        }
        let gate = cluster.hold_manifest();
        keys(&mut cx, "cmd-enter cmd-k");
        assert!(status(&shell, &cx).starts_with("This draft has changes."));
        gate.release();
        cx.run_until_parked();
        let text = status(&shell, &cx);
        assert!(text.starts_with(expected), "{text}");
        keys(&mut cx, "cmd-k");
        assert!(open(&shell, &cx), "warned anew");
        if view(&shell, &cx).stage == Stage::Review {
            keys(&mut cx, "escape");
        }
    }
    // On with the draft after someone else's change.
    set(&cluster, "ConfigMap", json!({"a": "theirs"}));
    keys(&mut cx, "cmd-enter cmd-k n");
    assert!(status(&shell, &cx).starts_with("Draft."));
    keys(&mut cx, "cmd-k");
    assert!(open(&shell, &cx), "warned anew");
    assert!(view(&shell, &cx).text.contains("a: two"));
}

/// The system repeats a key that is held down. That is no second press.
#[gpui_kit::test]
async fn holding_a_key_down_does_not_discard_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    let kept = |cx: &VisualTestContext| {
        assert!(view(&shell, cx).text.contains("a: two"));
        assert!(status(&shell, cx).starts_with("This draft has changes."));
    };
    for key in ["cmd-k", "cmd-r", "cmd-q"] {
        cx.simulate_modifiers_change(gpui_kit::Modifiers::command());
        cx.simulate_keystrokes(&[key; 4].join(" "));
        kept(&cx);
        release(&mut cx, key);
    }
    // The first press leaves the review, the next would warn, and so on.
    keys(&mut cx, "cmd-enter");
    cx.simulate_keystrokes("escape escape escape");
    // Letting go of something else is not letting go of Esc.
    release(&mut cx, "x");
    release(&mut cx, "cmd-z");
    cx.simulate_keystrokes("escape");
    kept(&cx);
    release(&mut cx, "escape");
    kept(&cx);
    keys(&mut cx, "escape");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
}

/// A click holds nothing down, so what its warning says is true at once.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn after_a_clicked_warning_one_key_press_discards(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    let discard = cx.debug_bounds("yaml-back").unwrap().center();
    cx.simulate_click(discard, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        status(&shell, &cx),
        "This draft has changes. Esc or Discard again discards them."
    );
    keys(&mut cx, "escape");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
}

/// Nor is a click elsewhere, while the key is still down, a second press.
#[gpui_kit::test]
async fn a_click_while_a_key_is_held_does_not_discard_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    let middle = cx.update(|window, _| window.bounds().size.center());
    for (key, modifiers) in [
        ("escape", gpui_kit::Modifiers::none()),
        ("cmd-k", gpui_kit::Modifiers::command()),
        ("cmd-r", gpui_kit::Modifiers::command()),
        ("cmd-q", gpui_kit::Modifiers::command()),
    ] {
        cx.simulate_modifiers_change(modifiers);
        cx.simulate_keystrokes(key);
        cx.simulate_click(middle, modifiers);
        cx.simulate_keystrokes(key);
        assert!(open(&shell, &cx), "{key}");
        assert!(view(&shell, &cx).text.contains("a: two"), "{key}");
        assert!(
            status(&shell, &cx).starts_with("This draft has changes."),
            "{key}"
        );
        release(&mut cx, key);
    }
}

/// The menu's Quit reaches the app alone when the window is in the background
/// or minimized. The draft is asked about all the same, and the window comes back.
#[gpui_kit::test]
async fn quitting_without_an_active_window_asks_first(cx: &mut TestAppContext) {
    // Quitting does nothing in a test. Bound first, this runs after the app's
    // own Quit, and only if nothing stopped the action before.
    let quits = Rc::new(Cell::new(0));
    let count = quits.clone();
    cx.update(|cx| {
        cx.on_action(move |_: &kybernetra_app::Quit, _| count.set(count.get() + 1));
    });
    let (shell, mut cx, _) = draft(cx).await;
    let quit = |cx: &mut VisualTestContext| {
        cx.deactivate_window();
        cx.update(|_, cx| {
            assert!(cx.active_window().is_none());
            cx.defer(|cx| cx.dispatch_action(&kybernetra_app::Quit));
        });
        cx.run_until_parked();
    };
    quit(&mut cx);
    assert_eq!(quits.get(), 0);
    assert!(status(&shell, &cx).starts_with("This draft has changes. Cmd-Q"));
    assert!(cx.update(|_, cx| cx.active_window().is_some()));
    // A click in the menu: only the pointer tells that no key is held down.
    let middle = cx.update(|window, _| window.bounds().size.center());
    cx.simulate_mouse_move(middle, None, gpui_kit::Modifiers::command());
    quit(&mut cx);
    assert_eq!(quits.get(), 0, "Cmd is still down");
    cx.simulate_mouse_move(middle, None, gpui_kit::Modifiers::none());
    quit(&mut cx);
    assert_eq!(quits.get(), 1);
}

#[gpui_kit::test]
async fn closing_the_window_asks_first(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    assert!(!cx.simulate_close(), "kept open");
    assert!(status(&shell, &cx).starts_with("This draft has changes."));
    assert!(cx.simulate_close());
}

#[gpui_kit::test]
async fn a_late_answer_to_a_review_that_was_left_is_ignored(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let idle = cluster.active_requests();
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter");
    assert!(status(&shell, &cx).starts_with("Asking"));
    assert_eq!(cluster.active_requests(), idle + 1);
    keys(&mut cx, "escape");
    assert_eq!(cluster.active_requests(), idle);
    gate.release();
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
}

#[gpui_kit::test]
async fn a_hidden_secret_cannot_be_drafted(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    set(&cluster, "Secret", json!({"a": "aHVudGVyMg=="}));
    keys(&mut cx, "r e");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    assert!(status(&shell, &cx).contains("Press v"));
    keys(&mut cx, "v e");
    let shown = view(&shell, &cx);
    assert_eq!(shown.stage, Stage::Edit);
    assert!(shown.text.contains("aHVudGVyMg=="));
    assert!(shown.status.unwrap().contains("must be base64"));
}

#[gpui_kit::test]
async fn debug_output_never_holds_a_secrets_values(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    set(&cluster, "Secret", json!({"a": "aHVudGVyMg=="}));
    keys(&mut cx, "r v e");
    let text = view(&shell, &cx).text;
    write(&mut cx, &text.replace("aHVudGVyMg==", "aHVudGVyMw=="));
    let drafted = format!("{:?}", view(&shell, &cx));
    keys(&mut cx, "cmd-enter");
    let shown = view(&shell, &cx);
    let diff = shown.diff.as_ref().unwrap();
    assert!(diff.contains("aHVudGVyMg==") && diff.contains("aHVudGVyMw=="));
    let reviewed = format!("{shown:?}");
    assert!(reviewed.contains("Review"), "the stage is still told");
    assert!(!drafted.contains("aHVu") && !reviewed.contains("aHVu"));
}

#[gpui_kit::test]
async fn characters_that_do_not_show_are_marked_in_a_review(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    let text = view(&shell, &cx).text;
    write(&mut cx, &text.replace("two", "t\u{202e}w\u{200b}o"));
    keys(&mut cx, "cmd-enter");
    let diff = view(&shell, &cx).diff.unwrap();
    assert!(diff.contains("t<U+202E>w<U+200B>o"), "{diff}");
    for c in [
        '\u{a0}',
        '\u{61c}',
        '\u{2003}',
        '\u{3164}',
        '\u{fe0f}',
        '\u{e0041}',
    ] {
        keys(&mut cx, "escape");
        write(&mut cx, &text.replace("two", &format!("t{c}wo")));
        keys(&mut cx, "cmd-enter");
        let diff = view(&shell, &cx).diff.unwrap();
        assert!(diff.contains(&format!("t<U+{:04X}>wo", c as u32)), "{diff}");
    }
}

/// `similar` counts the lines of this change wrong, which once left the review
/// empty under "this is what would change".
#[gpui_kit::test]
async fn a_change_among_repeated_lines_at_the_end_is_drawn(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    let object = |conf: &str| {
        json!({"apiVersion": "v1", "kind": "ConfigMap", "spec": {"conf": conf},
            "metadata": {"name": "checkout-config", "namespace": "payments"}})
    };
    cluster.set_manifest(
        "",
        "configmaps",
        "checkout-config",
        object("a {\n  b;\n  c;\n}\n\n}\n"),
    );
    keys(&mut cx, "r e");
    let text = view(&shell, &cx).text;
    assert!(text.ends_with("    }\n\n    }\n"), "{text}");
    write(
        &mut cx,
        &text.replace("    }\n\n    }\n", "    }\n    }\n    }\n"),
    );
    keys(&mut cx, "cmd-enter");
    let shown = view(&shell, &cx);
    assert_eq!(shown.stage, Stage::Review);
    let files = DiffFile::parse(&shown.diff.unwrap()).expect("it can be drawn");
    assert_eq!((files[0].additions(), files[0].deletions()), (1, 1));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_draft_can_be_made_reviewed_and_dropped_by_mouse(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    let click = |cx: &mut VisualTestContext, selector: &'static str| {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
        cx.run_until_parked();
    };
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    click(&mut cx, "yaml-edit");
    write(&mut cx, &text);
    set(&cluster, "ConfigMap", json!({"a": "theirs"}));
    click(&mut cx, "yaml-review");
    click(&mut cx, "yaml-continue");
    click(&mut cx, "yaml-review");
    assert!(view(&shell, &cx).diff.unwrap().contains("-  a: theirs"));
    click(&mut cx, "yaml-back");
    click(&mut cx, "yaml-back");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit, "warned");
    click(&mut cx, "yaml-back");
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    // Close has a warning of its own.
    click(&mut cx, "yaml-edit");
    write(&mut cx, &text);
    click(&mut cx, "yaml-close");
    assert!(open(&shell, &cx), "warned");
    click(&mut cx, "yaml-close");
    assert!(!open(&shell, &cx));
}

/// JSON kept on one line: a change far to the right must not be off screen.
#[gpui_kit::test]
async fn a_long_line_is_wrapped_in_a_review(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    set(
        &cluster,
        "ConfigMap",
        json!({"a": "word ".repeat(1_000) + "10"}),
    );
    keys(&mut cx, "r e");
    let text = view(&shell, &cx).text;
    write(&mut cx, &text.replace("word 10", "word 90"));
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    // Unwrapped, the few lines of this object end far above the middle.
    let middle = cx.update(|window, _| window.bounds().size.center());
    cx.simulate_event(gpui_kit::MouseDownEvent {
        button: gpui_kit::MouseButton::Left,
        position: middle,
        modifiers: gpui_kit::Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(
        middle,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("nothing".into()));
    keys(&mut cx, "cmd-c");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("word"));
}

/// Text that looks like a mark must not pass for the character it names.
#[gpui_kit::test]
async fn a_mark_and_text_that_looks_like_one_differ(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    set(&cluster, "ConfigMap", json!({"a": "x<U+200B>y"}));
    keys(&mut cx, "r e");
    let text = view(&shell, &cx).text;
    write(&mut cx, &text.replace("<U+200B>", "\u{200b}"));
    keys(&mut cx, "cmd-enter");
    let diff = view(&shell, &cx).diff.expect("a difference");
    assert!(diff.contains("-  a: x<U+003C>U+200B>y"), "{diff}");
    assert!(diff.contains("+  a: x<U+200B>y"), "{diff}");
}

/// Laying a new file over a large one must not hold the window for long.
#[gpui_kit::test]
async fn a_large_rewrite_is_compared_in_bounded_time(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    let file = |word: &str| {
        (0..24_000)
            .map(|i| format!("{i} {word}\n"))
            .collect::<String>()
    };
    set(&cluster, "ConfigMap", json!({"a": file("old")}));
    keys(&mut cx, "r e");
    let text = view(&shell, &cx).text;
    write(&mut cx, &text.replace("old", "new"));
    let start = std::time::Instant::now();
    keys(&mut cx, "cmd-enter");
    let took = start.elapsed();
    let diff = view(&shell, &cx).diff.expect("a difference");
    for (sign, word) in [('-', "old"), ('+', "new")] {
        let lines = diff
            .lines()
            .filter(|l| l.starts_with(sign) && l.ends_with(word));
        assert_eq!(lines.count(), 24_000);
    }
    assert!(took.as_secs() < 8, "{took:?}");
}
