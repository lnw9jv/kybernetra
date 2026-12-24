use std::sync::Arc;

use gpui_kit::{Keystroke, OwnedMenuItem, TestAppContext};
use kybernetra_app::{Quit, shutdown_on_quit};
use kybernetra_cluster::kube::Io;

#[gpui_kit::test]
async fn quit_shuts_down_io(cx: &mut TestAppContext) {
    let io = Arc::new(Io::new().expect("runtime"));
    cx.update(|cx| shutdown_on_quit(io.clone(), cx));
    assert!(!io.is_shut_down(), "nothing stops it before quit");

    cx.quit();

    assert!(io.is_shut_down());
}

/// The test platform cannot quit, so this checks how the user reaches it.
#[gpui_kit::test]
async fn cmd_q_and_the_menu_offer_quit(cx: &mut TestAppContext) {
    cx.update(|cx| {
        kybernetra_app::init(cx);

        let bound = cx
            .all_bindings_for_input(&[Keystroke::parse("cmd-q").expect("keystroke")])
            .iter()
            .any(|binding| binding.action().partial_eq(&Quit));
        assert!(bound, "cmd-q quits");

        let in_menu = cx
            .get_menus()
            .into_iter()
            .flatten()
            .flat_map(|menu| menu.items)
            .any(|item| matches!(item, OwnedMenuItem::Action { action, .. } if action.partial_eq(&Quit)));
        assert!(in_menu, "the app menu has Quit");
    });
}
