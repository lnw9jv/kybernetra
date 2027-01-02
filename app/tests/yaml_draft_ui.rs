mod common;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::diff::DiffFile;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use kybernetra::health::Level;
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Review};
use kybernetra::session::{Failure, Row};
use kybernetra::topology::TopologyError;
use kybernetra_app::MIN_WINDOW;
use kybernetra_app::shell::Shell;
use kybernetra_app::yaml::{Stage, YamlSummary};
use kybernetra_cluster::mock::{self, MockCluster};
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
    // Enter alone does nothing more.
    keys(&mut cx, "enter");
    assert_eq!((cluster.dry_runs(), cluster.applies()), (1, 0));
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
        cluster.answer_next_dry_run(Err(error));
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
        ("cmd-r", "Cmd-R"),
        ("escape", "Esc"),
        ("cmd-q", "Cmd-Q"),
        ("cmd-r", "Cmd-R"),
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
    keys(&mut cx, "cmd-k down enter enter");
    assert!(!open(&shell, &cx));
    assert_eq!(cluster.active_requests(), 0);
}

/// A warning left over from a review would hide what comes next, and let a
/// single press discard the draft.
#[gpui_kit::test]
async fn a_warning_does_not_outlast_its_step(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    // Back to the draft.
    keys(&mut cx, "cmd-enter cmd-r escape");
    assert!(status(&shell, &cx).starts_with("Draft."));
    keys(&mut cx, "cmd-r");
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
            cluster.answer_next_dry_run(Err(error));
        }
        let gate = cluster.hold_manifest();
        keys(&mut cx, "cmd-enter cmd-r");
        assert!(status(&shell, &cx).starts_with("This draft has changes."));
        gate.release();
        cx.run_until_parked();
        let text = status(&shell, &cx);
        assert!(text.starts_with(expected), "{text}");
        keys(&mut cx, "cmd-r");
        assert!(open(&shell, &cx), "warned anew");
        if view(&shell, &cx).stage == Stage::Review {
            keys(&mut cx, "escape");
        }
    }
    // On with the draft after someone else's change.
    set(&cluster, "ConfigMap", json!({"a": "theirs"}));
    keys(&mut cx, "cmd-enter cmd-r n");
    assert!(status(&shell, &cx).starts_with("Draft."));
    keys(&mut cx, "cmd-r");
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
    for key in ["cmd-r", "cmd-q"] {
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
    assert!(status(&shell, &cx).contains("Show values"));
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

/// What is stored, read again.
fn stored(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
    keys(cx, "r");
    view(shell, cx).text
}

fn manifest(text: String) -> Manifest {
    Manifest { text, masked: None }
}

#[gpui_kit::test]
async fn a_second_cmd_enter_applies_what_was_reviewed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    let status_text = status(&shell, &cx);
    for part in ["ConfigMap checkout-config", "staging", "/ payments"] {
        assert!(status_text.contains(part), "{status_text}");
    }
    keys(&mut cx, "cmd-enter");
    let shown = view(&shell, &cx);
    assert_eq!(shown.stage, Stage::View);
    assert!(shown.text.contains("a: two"));
    let status_text = shown.status.unwrap();
    assert!(status_text.starts_with("Applied. "), "{status_text}");
    assert!(status_text.contains("Pods may need a restart"));
    assert_eq!((cluster.dry_runs(), cluster.applies()), (1, 1));
    // The keys are the view's again, and it holds nothing to lose.
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
    assert!(stored(&shell, &mut cx).contains("a: two"));
    keys(&mut cx, "escape");
    assert!(!open(&shell, &cx));
}

/// Neither held down, nor tapped twice without letting go of Cmd.
#[gpui_kit::test]
async fn the_cmd_enter_that_asked_does_not_approve(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let gate = cluster.hold_manifest();
    cx.simulate_modifiers_change(gpui_kit::Modifiers::command());
    cx.simulate_keystrokes("cmd-enter cmd-enter");
    gate.release();
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-enter cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.applies(), 0);
    release(&mut cx, "cmd-enter");
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

/// Pressed again while the server is asked, and still down when it answers: that
/// press came before there was anything to approve.
#[gpui_kit::test]
async fn a_cmd_enter_from_before_the_answer_does_not_approve(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter");
    cx.simulate_modifiers_change(gpui_kit::Modifiers::command());
    cx.simulate_keystrokes("cmd-enter");
    gate.release();
    cx.run_until_parked();
    assert!(view(&shell, &cx).diff.is_some());
    cx.simulate_keystrokes("cmd-enter cmd-enter");
    assert_eq!(cluster.applies(), 0);
    release(&mut cx, "cmd-enter");
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

#[gpui_kit::test]
async fn nothing_but_a_review_that_shows_a_change_can_be_applied(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    // No change.
    keys(&mut cx, "e cmd-enter cmd-enter");
    assert!(status(&shell, &cx).contains("change nothing"));
    if cfg!(debug_assertions) {
        assert!(cx.debug_bounds("yaml-back").is_some());
        assert!(cx.debug_bounds("yaml-apply").is_none());
    }
    // Still being asked about, then left.
    keys(&mut cx, "escape");
    let text = view(&shell, &cx).text.replace("a: one", "a: two");
    write(&mut cx, &text);
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter cmd-enter escape");
    gate.release();
    cx.run_until_parked();
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    // Someone else's change.
    set(&cluster, "ConfigMap", json!({"a": "theirs"}));
    keys(&mut cx, "cmd-enter cmd-enter");
    assert!(status(&shell, &cx).starts_with("Someone changed"));
    // A refused draft.
    keys(&mut cx, "n");
    cluster.answer_next_dry_run(Err(DraftError::Rejected("no".into())));
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Edit);
    assert_eq!(cluster.applies(), 0);
}

#[gpui_kit::test]
async fn a_change_between_review_and_apply_withdraws_the_approval(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    set(&cluster, "ConfigMap", json!({"a": "one", "b": "theirs"}));
    keys(&mut cx, "cmd-enter");
    let shown = view(&shell, &cx);
    assert!(shown.diff.unwrap().contains("+  b: theirs"));
    assert!(shown.text.contains("a: two"), "the draft is kept");
    // It takes a new review, and that shows what would be undone.
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
    keys(&mut cx, "n cmd-enter");
    assert!(view(&shell, &cx).diff.unwrap().contains("-  b: theirs"));
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 2);
    assert!(status(&shell, &cx).starts_with("Applied. "));
}

#[gpui_kit::test]
async fn a_failed_apply_says_what_is_known_and_keeps_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let draft = view(&shell, &cx).text;
    let before = draft.replace("a: two", "a: one");
    let why = || DraftError::Read(Failure::Disconnected("timed out".into()).into());
    let lost = |now: Option<&str>| ApplyError::Lost {
        why: why(),
        now: now.map(|text| manifest(text.into())),
    };
    for (error, stage, expected) in [
        (
            DraftError::Rejected("no".into()).into(),
            Stage::Edit,
            "The server refused it: no",
        ),
        (
            lost(None),
            Stage::Edit,
            "It is unknown whether your change was saved",
        ),
        (lost(Some(&before)), Stage::Edit, "was not there when"),
        (
            lost(Some("a: other\n")),
            Stage::Review,
            "neither as before nor as reviewed",
        ),
    ] {
        cluster.answer_next_apply(Err(error));
        keys(&mut cx, "cmd-enter cmd-enter");
        let shown = view(&shell, &cx);
        let status = shown.status.unwrap();
        assert!(status.contains(expected), "{expected}: {status}");
        assert_eq!((shown.stage, shown.text), (stage, draft.clone()));
        if stage == Stage::Review {
            assert!(shown.diff.unwrap().contains("+a: other"));
            keys(&mut cx, "escape");
        }
    }
    // It was stored after all.
    cluster.answer_next_apply(Err(lost(Some(&draft))));
    keys(&mut cx, "cmd-enter cmd-enter");
    let status = status(&shell, &cx);
    assert!(
        status.starts_with("Applied, though the answer was unclear"),
        "{status}"
    );
    assert_eq!(view(&shell, &cx).stage, Stage::View);
    assert_eq!(cluster.applies(), 5, "none was sent again");
}

/// The Cmd-Enter that applied may still be down when the apply fails. Its
/// repeats must not ask for a new review, which would wipe out the reason.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn the_reason_an_apply_failed_stays_until_the_next_press(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let refuse = || cluster.answer_next_apply(Err(DraftError::Rejected("quota".into()).into()));
    let refused = |cx: &VisualTestContext| {
        assert_eq!(view(&shell, cx).stage, Stage::Edit);
        assert_eq!(status(&shell, cx), "The server refused it: quota");
    };
    keys(&mut cx, "cmd-enter");
    refuse();
    cx.simulate_modifiers_change(gpui_kit::Modifiers::command());
    // One at a time: the answer comes in between.
    for _ in 0..3 {
        cx.simulate_keystrokes("cmd-enter");
        refused(&cx);
    }
    release(&mut cx, "cmd-enter");
    refused(&cx);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);

    // A click holds nothing down: the next press counts at once.
    refuse();
    let click = |cx: &mut VisualTestContext, selector, modifiers| {
        let at = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(at, modifiers);
        cx.run_until_parked();
    };
    click(&mut cx, "yaml-apply", gpui_kit::Modifiers::none());
    refused(&cx);
    keys(&mut cx, "cmd-enter");
    assert_eq!(view(&shell, &cx).stage, Stage::Review);

    // And is not held up by a key that is still down.
    refuse();
    let command = gpui_kit::Modifiers::command();
    cx.simulate_modifiers_change(command);
    cx.simulate_keystrokes("cmd-enter");
    refused(&cx);
    click(&mut cx, "yaml-review", command);
    assert_eq!(view(&shell, &cx).stage, Stage::Review);
    assert_eq!(cluster.applies(), 3);
}

/// An error that leaves the result open is not called a refusal.
#[gpui_kit::test]
async fn an_unclear_answer_is_not_called_a_refusal(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let draft = view(&shell, &cx).text;
    let before = draft.replace("a: two", "a: one");
    for now in [None, Some(before), Some("a: other\n".into()), Some(draft)] {
        cluster.answer_next_apply(Err(ApplyError::Lost {
            why: DraftError::Rejected("HTTP 500".into()),
            now: now.map(manifest),
        }));
        keys(&mut cx, "cmd-enter cmd-enter");
        let status = status(&shell, &cx);
        assert!(status.contains("The server answered: HTTP 500"), "{status}");
        assert!(!status.contains("refused"), "{status}");
        if view(&shell, &cx).stage == Stage::Review {
            keys(&mut cx, "escape");
        }
    }
    assert_eq!(view(&shell, &cx).stage, Stage::View, "the last was stored");
}

#[gpui_kit::test]
async fn an_object_stored_otherwise_than_reviewed_is_pointed_out(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    cluster.answer_next_apply(Ok(manifest("a: webhook\n".into())));
    keys(&mut cx, "cmd-enter cmd-enter");
    let shown = view(&shell, &cx);
    assert_eq!(shown.text, "a: webhook\n");
    let status = shown.status.unwrap();
    assert!(
        status.contains("something else than the review"),
        "{status}"
    );
}

/// Once sent it cannot be called back, so leaving is warned about, and Esc
/// does not pretend to cancel.
#[gpui_kit::test]
async fn an_apply_under_way_is_not_left_unseen(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter cmd-enter escape escape n");
    assert!(status(&shell, &cx).starts_with("Applying to staging"));
    keys(&mut cx, "cmd-r");
    assert!(status(&shell, &cx).starts_with("The change is being sent. Cmd-R again"));
    gate.release();
    cx.run_until_parked();
    assert!(status(&shell, &cx).starts_with("Applied. "));
    assert_eq!(cluster.applies(), 1);
}

/// A webhook may change an object whose text the user left alone.
#[gpui_kit::test]
async fn an_apply_of_an_unchanged_draft_is_not_left_unseen(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    let after = view(&shell, &cx).text.replace("a: one", "a: webhook");
    cluster.answer_next_dry_run(Ok(Review {
        after: manifest(after),
        notes: vec![],
    }));
    keys(&mut cx, "e cmd-enter");
    let gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter");
    for (key, name) in [("cmd-r", "Cmd-R"), ("cmd-q", "Cmd-Q")] {
        keys(&mut cx, key);
        assert!(open(&shell, &cx), "{key}");
        let warning = format!("The change is being sent. {name}");
        assert!(status(&shell, &cx).starts_with(&warning), "{key}");
    }
    assert_eq!(cluster.applies(), 1);
    // With the answer there is nothing left to lose.
    gate.release();
    cx.run_until_parked();
    keys(&mut cx, "cmd-r");
    assert!(!open(&shell, &cx));
}

#[gpui_kit::test]
async fn an_approval_does_not_outlive_its_context(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter cmd-k down enter enter");
    assert!(!open(&shell, &cx));
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 0);
}

#[gpui_kit::test]
async fn an_applied_secret_is_hidden_again(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = yaml(cx).await;
    set(&cluster, "Secret", json!({"a": "aHVudGVyMg=="}));
    keys(&mut cx, "r v e");
    let text = view(&shell, &cx).text;
    write(&mut cx, &text.replace("aHVudGVyMg==", "aHVudGVyMw=="));
    keys(&mut cx, "cmd-enter cmd-enter");
    let shown = view(&shell, &cx);
    assert!(shown.text.contains("<hidden, 7 bytes>"), "{}", shown.text);
    assert!(shown.status.unwrap().starts_with("Applied. "));
    keys(&mut cx, "v");
    assert!(view(&shell, &cx).text.contains("aHVudGVyMw=="));
}

#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_double_click_on_review_does_not_apply(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let none = gpui_kit::Modifiers::none();
    let review = cx.debug_bounds("yaml-review").unwrap().center();
    cx.simulate_click(review, none);
    cx.run_until_parked();
    cx.simulate_click(review, none);
    cx.run_until_parked();
    assert_eq!(
        (view(&shell, &cx).stage, cluster.applies()),
        (Stage::Review, 0)
    );
    // The button applies at once, with no key to let go of.
    let apply = cx.debug_bounds("yaml-apply").unwrap().center();
    cx.simulate_click(apply, none);
    cx.run_until_parked();
    assert_eq!(cluster.applies(), 1);
    assert_eq!(view(&shell, &cx).stage, Stage::View);
}

/// Cloud providers make long context names, and an object's may have 253
/// characters. A kubeconfig sets no limit at all. In the smallest window they
/// must not push the difference off the window, where it could be approved unseen.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_long_context_name_leaves_room_for_the_difference(cx: &mut TestAppContext) {
    let endless = "production-cluster-".repeat(200);
    for name in [
        "arn:aws:eks:ap-southeast-1:123456789012:cluster/payments-production",
        "gke_my-company-production_asia-southeast1_payments-production-cluster-01",
        &endless,
    ] {
        let (mut contexts, demo) = mock::demo();
        let cluster = demo.cluster(&contexts[0]).unwrap();
        contexts[0].name = name.into();
        cluster.set_rows(
            "apps",
            "deployments",
            vec![Row {
                name: "long-name".repeat(28) + "x",
                namespace: Some("payments".into()),
                uid: "u-long".into(),
                ..Default::default()
            }],
        );
        let mut connector = mock::MockConnector::new();
        connector.add(&contexts[0], cluster.clone());
        let store = common::writable_demo_store();
        let (shell, mut cx) =
            common::open_with_store(cx, contexts, Arc::new(connector), store).await;
        cx.simulate_resize(MIN_WINDOW);
        shell.update_in(&mut cx, |shell, window, cx| {
            shell.choose_context(0, window, cx)
        });
        cx.run_until_parked();
        keys(&mut cx, "down y e");
        let text = view(&shell, &cx).text;
        let text = text + "x: 1\n";
        write(&mut cx, &text);
        let warning = "Also managed by helm, which may undo the edit.";
        cluster.answer_next_dry_run(Ok(Review {
            after: manifest(text),
            notes: vec![warning.into()],
        }));
        keys(&mut cx, "cmd-enter");
        let shown = view(&shell, &cx);
        assert_eq!(shown.stage, Stage::Review);
        let text = shown.status.unwrap();
        assert!(text.contains(name), "the target is named");
        assert!(text.starts_with(warning), "names must not push it down");
        // The difference begins where the status ends, with room for some lines.
        let status = cx.debug_bounds("yaml-status").unwrap();
        assert!(
            status.bottom() < MIN_WINDOW.height - gpui_kit::px(120.),
            "{name}: {status:?}"
        );
        let apply = cx.debug_bounds("yaml-apply").unwrap();
        assert!(apply.right() <= MIN_WINDOW.width, "{name}: {apply:?}");
        assert!(apply.bottom() < status.top(), "{name}: {apply:?}");
        if name != endless {
            continue;
        }
        // What does not fit can be scrolled to, up to its end.
        let (area, text) = ("yaml-target", "yaml-target-text");
        let shown = cx.debug_bounds(area).unwrap();
        assert!(cx.debug_bounds(text).unwrap().bottom() > shown.bottom());
        cx.simulate_event(gpui_kit::ScrollEvent {
            position: shown.center(),
            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                gpui_kit::px(0.),
                gpui_kit::px(-100_000.),
            )),
            ..Default::default()
        });
        cx.run_until_parked();
        let end = cx.debug_bounds(text).unwrap().bottom();
        assert!(end <= shown.bottom() + gpui_kit::px(1.), "{area}: {end:?}");
    }
}

/// Nor may a long warning, all of which can still be scrolled to.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_long_warning_leaves_room_for_the_difference(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let bottom = |cx: &mut VisualTestContext| cx.debug_bounds("yaml-status").unwrap().bottom();
    let after = view(&shell, &cx).text;
    for (width, height) in [(800., 600.), (1536., 1000.)] {
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(width), gpui_kit::px(height)));
        cluster.answer_next_dry_run(Ok(Review {
            after: manifest(after.clone()),
            notes: vec!["some-operator-controller, ".repeat(200)],
        }));
        keys(&mut cx, "cmd-enter");
        assert!(view(&shell, &cx).diff.is_some());
        let long = bottom(&mut cx);
        assert!(long < gpui_kit::px(height / 2.), "{width}: {long:?}");
        keys(&mut cx, "escape");
        let short = bottom(&mut cx);
        assert!(
            short < long,
            "{width}: a short text takes no more than it needs"
        );
    }
}

/// A click is no key held down, and is not stopped by one.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn keys_and_clicks_can_be_mixed(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let command = gpui_kit::Modifiers::command();
    cx.simulate_modifiers_change(command);
    cx.simulate_keystrokes("cmd-enter");
    let apply = cx.debug_bounds("yaml-apply").unwrap().center();
    cx.simulate_click(apply, command);
    cx.run_until_parked();
    assert_eq!(cluster.applies(), 1);
    release(&mut cx, "cmd-enter");

    keys(&mut cx, "e");
    let text = view(&shell, &cx).text.replace("a: two", "a: three");
    write(&mut cx, &text);
    let review = cx.debug_bounds("yaml-review").unwrap().center();
    cx.simulate_click(review, gpui_kit::Modifiers::none());
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 2);
}

/// A click in the difference must not take the keys away.
#[gpui_kit::test]
async fn cmd_enter_applies_after_a_click_in_the_difference(cx: &mut TestAppContext) {
    let (_, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    let size = cx.update(|window, _| window.bounds().size);
    let text = gpui_kit::point(size.width / 2., size.height / 6.);
    cx.simulate_click(text, gpui_kit::Modifiers::none());
    keys(&mut cx, "cmd-enter");
    assert_eq!(cluster.applies(), 1);
}

/// The accent says which button writes to the cluster.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn only_apply_is_filled(cx: &mut TestAppContext) {
    let (_shell, mut cx, _) = draft(cx).await;
    let filled = |cx: &mut VisualTestContext, selector: &'static str| {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.update(|window, cx| {
            let area = bounds.scale(window.scale_factor());
            let accent = gpui_kit::Background::from(cx.theme().primary);
            let mut quads = window.painted_quads().into_iter();
            quads.any(|quad| quad.bounds == area && quad.background == accent)
        })
    };
    for selector in ["yaml-review", "yaml-back", "yaml-close"] {
        assert!(!filled(&mut cx, selector), "{selector}");
    }
    keys(&mut cx, "cmd-enter");
    assert!(filled(&mut cx, "yaml-apply"));
    for selector in ["yaml-back", "yaml-close"] {
        assert!(!filled(&mut cx, selector), "{selector}");
    }
}

#[gpui_kit::test]
async fn each_message_has_its_level(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    let level = |cx: &VisualTestContext| view(&shell, cx).level;
    assert_eq!(level(&cx), Level::Neutral);
    keys(&mut cx, "cmd-enter");
    assert_eq!(level(&cx), Level::Good);
    keys(&mut cx, "cmd-r");
    assert_eq!(level(&cx), Level::Warning, "about to leave");
    keys(&mut cx, "escape");
    cluster.answer_next_dry_run(Err(DraftError::Rejected("no".into())));
    keys(&mut cx, "cmd-enter");
    assert_eq!(level(&cx), Level::Bad);
    set(&cluster, "ConfigMap", json!({"a": "theirs"}));
    keys(&mut cx, "cmd-enter");
    assert_eq!(level(&cx), Level::Warning, "someone else changed it");
    keys(&mut cx, "n cmd-enter");
    keys(&mut cx, "cmd-enter");
    assert_eq!(level(&cx), Level::Good, "{}", status(&shell, &cx));
}

/// What the menu of contexts warns about, while it is open.
fn menu(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<Option<String>> {
    shell.read_with(cx, |s, _| s.context_menu().map(|menu| menu.warning))
}

const SWITCH: &str = "This draft has changes. Choosing the context again discards them.";

#[gpui_kit::test]
async fn the_menu_warns_before_a_draft_is_lost(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    keys(&mut cx, "cmd-k");
    assert_eq!(menu(&shell, &cx), Some(None), "opening it is free");
    keys(&mut cx, "down enter");
    assert_eq!(menu(&shell, &cx), Some(Some(SWITCH.into())));
    assert!(view(&shell, &cx).text.contains("a: two"));
    keys(&mut cx, "enter");
    assert_eq!(menu(&shell, &cx), None);
    assert!(!open(&shell, &cx));
}

#[gpui_kit::test]
async fn a_held_enter_does_not_discard_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    keys(&mut cx, "cmd-k down");
    cx.simulate_keystrokes("enter enter enter enter");
    // The pointer tells which modifiers are down, not which keys.
    let middle = cx.update(|window, _| window.bounds().size.center());
    cx.simulate_mouse_move(middle, None, gpui_kit::Modifiers::none());
    release(&mut cx, "x");
    cx.simulate_keystrokes("enter");
    assert_eq!(menu(&shell, &cx), Some(Some(SWITCH.into())));
    assert!(view(&shell, &cx).text.contains("a: two"));
}

#[gpui_kit::test]
async fn moving_or_closing_withdraws_the_warning(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    for back in ["up down", "escape cmd-k down", "cmd-k cmd-k down"] {
        keys(&mut cx, "cmd-k down enter");
        assert_eq!(menu(&shell, &cx), Some(Some(SWITCH.into())), "{back}");
        keys(&mut cx, back);
        assert_eq!(menu(&shell, &cx), Some(None), "{back}");
        keys(&mut cx, "enter");
        assert!(open(&shell, &cx), "{back}: warned anew");
        keys(&mut cx, "escape");
        assert!(status(&shell, &cx).starts_with("Draft."), "{back}");
    }
    // The keys are back in the draft.
    keys(&mut cx, "z");
    assert!(view(&shell, &cx).text.contains('z'));
}

/// Leave to go to one cluster is no leave to go to another.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn another_context_warns_anew(cx: &mut TestAppContext) {
    let (mut contexts, demo) = mock::demo();
    let cluster = demo.cluster(&contexts[0]).unwrap();
    let mut connector = mock::MockConnector::new();
    contexts.push(contexts[1].clone());
    contexts[2].name = "third".into();
    for context in &contexts {
        connector.add(context, cluster.clone());
    }
    let store = common::writable_demo_store();
    let (shell, mut cx) = common::open_with_store(cx, contexts, Arc::new(connector), store).await;
    keys(&mut cx, "enter down y e");
    let text = view(&shell, &cx).text + "x: 1\n";
    write(&mut cx, &text);
    keys(&mut cx, "cmd-k down enter");
    let third = cx.debug_bounds("menu-context-2").unwrap().center();
    cx.simulate_click(third, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(open(&shell, &cx));
    assert_eq!(menu(&shell, &cx), Some(Some(SWITCH.into())));
    cx.simulate_click(third, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert!(!open(&shell, &cx));
}

#[gpui_kit::test]
async fn an_apply_under_way_is_named_in_the_menu(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    let _gate = cluster.hold_manifest();
    keys(&mut cx, "cmd-enter cmd-k down enter");
    let warning = menu(&shell, &cx).flatten().unwrap();
    assert!(
        warning.starts_with("The change is being sent. Choosing the context again leaves"),
        "{warning}"
    );
}

/// The click that closes the menu must not write, nor press anything else.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_click_beside_the_menu_presses_nothing(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    keys(&mut cx, "cmd-enter");
    keys(&mut cx, "cmd-k");
    let apply = cx.debug_bounds("yaml-apply").unwrap().center();
    cx.simulate_click(apply, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(menu(&shell, &cx), None);
    assert_eq!(
        (view(&shell, &cx).stage, cluster.applies()),
        (Stage::Review, 0)
    );
    // The next click counts.
    cx.simulate_click(apply, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cluster.applies(), 1);
}

/// The second half of a double click is no answer to what the first asked.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_double_click_in_the_menu_keeps_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    keys(&mut cx, "cmd-k");
    let position = cx.debug_bounds("menu-context-1").unwrap().center();
    let click = |cx: &mut VisualTestContext, click_count| {
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position,
            click_count,
            button: gpui_kit::MouseButton::Left,
            ..Default::default()
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            position,
            click_count,
            button: gpui_kit::MouseButton::Left,
            ..Default::default()
        });
        cx.run_until_parked();
    };
    click(&mut cx, 1);
    click(&mut cx, 2);
    assert_eq!(menu(&shell, &cx), Some(Some(SWITCH.into())));
    assert!(view(&shell, &cx).text.contains("a: two"));
    click(&mut cx, 1);
    assert!(!open(&shell, &cx));
}

/// Its second half comes before the warning can be read.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_double_click_does_not_lose_the_draft(cx: &mut TestAppContext) {
    let (shell, mut cx, _) = draft(cx).await;
    for button in ["yaml-back", "yaml-close"] {
        let at = cx.debug_bounds(button).unwrap().center();
        common::click_at(&mut cx, at, 1);
        common::click_at(&mut cx, at, 2);
        assert_eq!(view(&shell, &cx).stage, Stage::Edit, "{button}");
        assert!(view(&shell, &cx).text.contains("a: two"), "{button}");
    }
    let close = cx.debug_bounds("yaml-close").unwrap().center();
    common::click_at(&mut cx, close, 1);
    assert!(!open(&shell, &cx), "a click of its own counts");
}

/// Wherever on `Review` it was, and whatever took its place.
#[gpui_kit::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI records element bounds only in debug builds"
)]
async fn a_double_click_on_the_edge_of_review_only_reviews(cx: &mut TestAppContext) {
    let (shell, mut cx, cluster) = draft(cx).await;
    for theirs in [false, true] {
        if theirs {
            keys(&mut cx, "escape");
            set(&cluster, "ConfigMap", json!({"a": "theirs"}));
        }
        let review = cx.debug_bounds("yaml-review").unwrap();
        let edge = gpui_kit::point(review.right() - gpui_kit::px(3.), review.center().y);
        common::click_at(&mut cx, edge, 1);
        common::click_at(&mut cx, edge, 2);
        assert_eq!(view(&shell, &cx).stage, Stage::Review, "{theirs}");
        let after = cx.debug_bounds("yaml-reviewed").unwrap();
        assert_eq!(after, review, "it keeps its place");
    }
}
