use gpui_kit::{
    AppContext as _, ClipboardItem, Entity, EntityInputHandler as _, TestAppContext,
    VisualTestContext, WindowOptions, px, size,
};
use kybernetra_terminal_lab::view::{TerminalView, bind_keys, row_runs};
use kybernetra_terminal_lab::vt::{Cell, Rgb, Row, Screen};

async fn open(cx: &mut TestAppContext) -> (Entity<TerminalView>, VisualTestContext) {
    let task = cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| TerminalView::new(window, cx))
        })
    });
    let (window, view) = task.await.expect("window opens");
    let mut cx = VisualTestContext::from_window(window, cx);
    // GPUI reports focus and registers input handlers only for the active window.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (view, cx)
}

fn screen(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Screen {
    view.update(cx, |view, _| view.screen())
}

fn has_row(screen: &Screen, needle: &str) -> bool {
    screen.rows.iter().any(|row| row.text().contains(needle))
}

#[gpui_kit::test]
async fn demo_is_rendered_on_open(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    assert!(has_row(&screen(&view, &mut cx), "สวัสดี"));
}

#[gpui_kit::test]
async fn typed_text_echoes_to_screen(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let (_, before_y) = screen(&view, &mut cx).cursor.unwrap();

    cx.simulate_input("ls ก");
    cx.simulate_keystrokes("enter");

    let after = screen(&view, &mut cx);
    assert!(has_row(&after, "ls ก"));
    assert_eq!(after.cursor, Some((0, before_y + 1)));
}

#[gpui_kit::test]
async fn marked_text_is_not_sent_until_committed(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let before = screen(&view, &mut cx);
    let (x, y) = before.cursor.unwrap();

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "か", None, window, cx)
        })
    });
    assert_eq!(screen(&view, &mut cx), before, "preedit stays local");

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_text_in_range(None, "漢", window, cx)
        })
    });
    let after = screen(&view, &mut cx);
    assert_eq!(after.cursor, Some((x + 2, y)));
    assert_eq!(after.rows[y as usize].text(), "漢");
}

#[gpui_kit::test]
async fn keys_during_composition_are_left_to_the_ime(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    cx.simulate_input("ab");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "か", None, window, cx)
        })
    });
    let before = screen(&view, &mut cx);

    for key in [
        "backspace",
        "enter",
        "tab",
        "escape",
        "up",
        "down",
        "left",
        "right",
    ] {
        cx.simulate_keystrokes(key);
        assert_eq!(
            screen(&view, &mut cx),
            before,
            "IME owns {key} while composing"
        );
    }
}

#[gpui_kit::test]
async fn empty_commit_ends_composition(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let (_, y) = screen(&view, &mut cx).cursor.unwrap();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "か", None, window, cx);
            // An IME cancelling composition commits empty text.
            view.replace_text_in_range(None, "", window, cx);
        })
    });

    cx.simulate_keystrokes("enter");
    assert_eq!(screen(&view, &mut cx).cursor, Some((0, y + 1)));
}

#[gpui_kit::test]
async fn backspace_after_wide_char_returns_to_its_start(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let (x, y) = screen(&view, &mut cx).cursor.unwrap();
    cx.simulate_input("漢");
    cx.simulate_keystrokes("backspace");
    let after = screen(&view, &mut cx);
    assert_eq!(after.cursor, Some((x, y)));
    assert_eq!(after.rows[y as usize].text(), "");
}

#[gpui_kit::test]
async fn cmd_shortcuts_are_not_encoded(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let before = screen(&view, &mut cx);
    cx.simulate_keystrokes("cmd-x");
    assert_eq!(screen(&view, &mut cx), before);
}

#[gpui_kit::test]
async fn paste_action_echoes_clipboard(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    cx.write_to_clipboard(ClipboardItem::new_string("get pods".into()));
    cx.simulate_keystrokes("cmd-v");
    assert!(has_row(&screen(&view, &mut cx), "get pods"));
}

#[gpui_kit::test]
async fn unsafe_paste_sets_status_and_sends_nothing(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let before = screen(&view, &mut cx);
    cx.write_to_clipboard(ClipboardItem::new_string("a\nb".into()));
    cx.simulate_keystrokes("cmd-v");

    assert_eq!(screen(&view, &mut cx), before);
    let status = view.read_with(&cx, |view, _| view.status().map(str::to_owned));
    assert!(status.unwrap_or_default().contains("Paste refused"));
}

#[gpui_kit::test]
async fn window_resize_changes_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx).await;
    cx.simulate_resize(size(px(400.), px(180.)));
    cx.run_until_parked();

    let (cell, grid) = view.read_with(&cx, |view, _| (view.cell(), view.size()));
    let cols = (px(400.) / cell.width).floor() as u16;
    assert_eq!(grid, (cols, (px(180.) / cell.height).floor() as u16));
    assert_eq!(grid.1, 10);
}

#[gpui_kit::test]
async fn tiny_window_clamps_to_one_cell(cx: &mut TestAppContext) {
    let (view, cx) = open(cx).await;
    cx.simulate_resize(size(px(1.), px(1.)));
    cx.run_until_parked();
    assert_eq!(view.read_with(&cx, |view, _| view.size()), (1, 1));
}

#[gpui_kit::test]
async fn closing_window_frees_terminal(cx: &mut TestAppContext) {
    let (view, mut cx) = open(cx).await;
    let alive = view.read_with(&cx, |view, _| view.terminal_alive());
    drop(view);

    // The test platform keeps its active window (and the input handler that
    // holds the view) alive after removal; a closing native window resigns first.
    cx.deactivate_window();
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(alive.upgrade().is_none());
}

#[test]
fn inverse_and_italic_cells_look_different() {
    let cell = |text: &str| Cell {
        text: text.into(),
        ..Cell::default()
    };
    let row = Row {
        cells: vec![
            cell("a"),
            Cell {
                inverse: true,
                ..cell("b")
            },
            Cell {
                italic: true,
                ..cell("c")
            },
            // Its text takes the plain color here, on its own background.
            Cell {
                inverse: true,
                bg: Some(Rgb(0xd8, 0xde, 0xe9)),
                ..cell("d")
            },
        ],
    };

    let (text, runs) = row_runs(&row);

    assert_eq!(text, "abcd");
    assert_eq!(runs.len(), 4, "no two neighbours merge");
    let (plain, inverse, italic, on_color) = (&runs[0], &runs[1], &runs[2], &runs[3]);
    assert_eq!(plain.background_color, None);
    assert_eq!(inverse.background_color, Some(plain.color));
    assert_ne!(inverse.color, plain.color);
    assert_ne!(italic.font, plain.font);
    assert_eq!(on_color.color, plain.color);
    assert_ne!(on_color.background_color, None);
}
