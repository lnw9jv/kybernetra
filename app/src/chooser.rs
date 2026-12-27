//! Picking one container of a Pod, for the log and terminal views.

use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    ScrollHandle, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use kybernetra::logs::Container;
use kybernetra::topology::ContainerKind;

use crate::shell::{Shell, mark};
use crate::ui::once;

/// The rows, named `{id}-{index}`. A click does `pick`.
pub(crate) fn rows(
    id: &'static str,
    containers: &[Container],
    highlight: usize,
    scroll: &ScrollHandle,
    pick: fn(&mut Shell, usize, &mut Window, &mut Context<Shell>),
    cx: &mut Context<Shell>,
) -> AnyElement {
    let hover = cx.theme().list_hover;
    v_flex()
        .id((id, usize::MAX))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .children(containers.iter().enumerate().map(|(ix, container)| {
            let row = div()
                .id((id, ix))
                .debug_selector(move || format!("{id}-{ix}"))
                .px_3()
                .py_1()
                .border_l_2()
                .child(label(container))
                .on_click(cx.listener(once(move |this, window, cx| pick(this, ix, window, cx))));
            if ix == highlight {
                mark(row, true, cx)
            } else {
                row.hover(|row| row.bg(hover))
            }
        }))
        .into_any_element()
}

/// `app, restarted 2 times`, `migrate (init)`.
pub(crate) fn label(container: &Container) -> String {
    let mut label = container.name.clone();
    match container.kind {
        ContainerKind::Regular => {}
        ContainerKind::Init => label += " (init)",
        ContainerKind::Ephemeral => label += " (ephemeral)",
    }
    match container.restarts {
        0 => {}
        1 => label += ", restarted 1 time",
        n => label += &format!(", restarted {n} times"),
    }
    if let Some(reason) = &container.waiting {
        label += &format!(", waiting: {reason}");
    }
    label
}
