use std::sync::Arc;

use gpui_kit::{App, AppContext as _, QuitMode, TaskExt as _, TitlebarOptions, WindowOptions};
use kybernetra_app::shell::{Shell, failure_message};
use kybernetra_cluster::kube::{self, Io};
use kybernetra_cluster::{Router, mock};

fn main() -> std::io::Result<()> {
    let io = Arc::new(Io::new()?);
    // The demo contexts always come first. Kubeconfig contexts come from
    // `$KUBECONFIG` only, are listed, and connect only when chosen.
    let (mut contexts, demo) = mock::demo();
    let mut notice = None;
    let kube = match kube::from_env(&io) {
        Ok(Some((entries, connector))) => {
            contexts.extend(entries);
            Some(connector)
        }
        Ok(None) => None,
        // The selector says so too: without a terminal stderr is lost.
        Err(failure) => {
            let text = failure_message(&failure);
            eprintln!("kubeconfig ignored: {text}");
            // It is read once, at startup, so only a restart picks up a fix.
            notice = Some(format!(
                "$KUBECONFIG ignored. {text}. Fix it, then restart the app."
            ));
            None
        }
    };
    let connector = Arc::new(Router::new(demo, kube));

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            kybernetra_app::init(cx);
            kybernetra_app::shutdown_on_quit(io, cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Kybernetra".into()),
                    ..Default::default()
                }),
                window_min_size: Some(kybernetra_app::MIN_WINDOW),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let shell = Shell::new(window, cx, contexts, connector);
                    match notice {
                        Some(text) => shell.with_notice(text),
                        None => shell,
                    }
                })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}
