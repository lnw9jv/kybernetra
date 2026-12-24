use gpui_kit::{App, AppContext as _, QuitMode, TaskExt as _, TitlebarOptions, WindowOptions};
use kybernetra_terminal_lab::view::{TerminalView, bind_keys};

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Kybernetra terminal lab".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| TerminalView::new(window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
