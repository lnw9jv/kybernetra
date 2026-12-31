//! The window around the views: its glass, title bar, card and key bar.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, TitleBar, h_flex};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Div, Entity, FontWeight, Hsla, InteractiveElement as _,
    ParentElement as _, Pixels, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Task, TitlebarOptions, Window, WindowBackgroundAppearance, WindowOptions, div,
    point, px, rgb, transparent_black,
};
use kybernetra::catalog::kind_title;
use kybernetra::health::Level;
use kybernetra::session::{CatalogState, ListState, Session};

use crate::MIN_WINDOW;
use crate::theme::{GLASS_ALPHA, Palette, palette};
use crate::ui::{SMALL, key, symbol};

const TITLE_BAR: f32 = 42.;
/// Past the traffic lights of macOS.
const TITLE_BAR_START: f32 = 92.;
/// All the bar keeps free on both sides. Windows and Linux put three buttons
/// at the end.
const TITLE_BAR_SIDES: f32 = if cfg!(target_os = "macos") {
    TITLE_BAR_START + 14.
} else {
    TITLE_BAR_START + 14. + 120.
};

/// Of the main window, whose title bar the app draws.
pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Kybernetra".into()),
            traffic_light_position: Some(point(px(14.), px(14.))),
            ..TitleBar::title_bar_options()
        }),
        window_min_size: Some(MIN_WINDOW),
        window_background: WindowBackgroundAppearance::Blurred,
        ..TitleBar::window_options()
    }
}

/// Opens the window with nothing of its own behind the view, which paints all
/// of it: the kit's background would hide the glass.
pub fn open_window<V: gpui_kit::Render>(
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>> {
    let built = Rc::new(RefCell::new(None));
    let view = built.clone();
    let window = cx.open_window(window_options(), move |window, cx| {
        let view = build(window, cx);
        *built.borrow_mut() = Some(view.clone());
        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx).bg(transparent_black()))
    });
    cx.spawn(async move |_| {
        let window = window.await?.into();
        let view = view.borrow_mut().take().expect("the window was built");
        Ok((window, view))
    })
}

/// Whether the user asked macOS for less transparency. Other systems have no
/// blur to rely on.
#[cfg(target_os = "macos")]
pub fn reduce_transparency() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
}

#[cfg(not(target_os = "macos"))]
pub fn reduce_transparency() -> bool {
    true
}

/// What the window is painted with: a tint over the blur, or a plain colour.
pub fn surface(opaque: bool, palette: &Palette) -> Hsla {
    if opaque {
        rgb(palette.glass_opaque).into()
    } else {
        Hsla::from(rgb(palette.glass)).opacity(GLASS_ALPHA)
    }
}

/// Over the glass, to mark what is chosen there. Only [`Palette::text`] can be
/// read on it.
pub(crate) fn fill(cx: &App) -> Hsla {
    Hsla::from(rgb(0xffffff)).opacity(palette(cx).fill)
}

/// Where the user is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub context: Option<String>,
    /// The one being connected to, even before the catalog loads or when it
    /// fails, or what several are called. `None` for a cluster-scoped kind.
    pub namespace: Option<String>,
    pub kind: Option<String>,
}

pub fn place(session: &Session) -> Place {
    let Some(target) = session.target() else {
        return Place::default();
    };
    let items = match session.catalog() {
        CatalogState::Ready(items) => &items[..],
        _ => &[],
    };
    let (namespace, kind) = match session.navigation() {
        Some(nav) => (
            nav.selected.namespaced.then(|| nav.scope.title()),
            Some(kind_title(&nav.selected, items)),
        ),
        None => (Some(target.scope.title()), None),
    };
    Place {
        context: Some(target.context.clone()),
        namespace,
        kind,
    }
}

/// Whether the table is up to date.
pub fn list_state(session: &Session) -> (&'static str, Level) {
    if session.is_refreshing() {
        return ("Refreshing", Level::Neutral);
    }
    match (session.catalog(), session.list()) {
        (CatalogState::Failed(_), _) | (_, ListState::Failed(_)) => ("Failed", Level::Bad),
        (_, ListState::Ready(_)) => ("Live", Level::Good),
        (_, ListState::Disconnected { .. }) => ("Reconnecting", Level::Warning),
        (_, ListState::WatchDenied { .. } | ListState::Ended { .. }) => {
            ("Not updating", Level::Warning)
        }
        (_, ListState::Partial { troubles, .. }) => {
            let state = if troubles.iter().any(|trouble| trouble.is_retried()) {
                "Reconnecting"
            } else {
                "Incomplete"
            };
            (state, Level::Warning)
        }
        // Discovery is done and found nothing to list.
        (CatalogState::Ready(_), ListState::Idle) => ("Nothing to list", Level::Neutral),
        _ => ("Connecting", Level::Neutral),
    }
}

/// `context` is shown only where nothing below does, and `state` only where the
/// table is.
pub(crate) fn title_bar(
    place: Option<Place>,
    context: Option<Stateful<Div>>,
    state: Option<(&'static str, Level)>,
    help: Stateful<Div>,
    window: &Window,
    cx: &App,
) -> TitleBar {
    let dim: Hsla = rgb(palette(cx).glass_dim).into();
    let part = |id: &'static str, text: String| {
        let text = SharedString::from(text);
        let whole = text.clone();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .min_w_0()
            .truncate()
            .child(text)
            .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
    };
    let mut parts = Vec::new();
    if let Some(place) = place {
        parts.extend(context.map(|context| context.min_w_0().font_weight(FontWeight::SEMIBOLD)));
        parts.extend(place.namespace.map(|text| part("title-namespace", text)));
        parts.extend(place.kind.map(|text| part("title-kind", text)));
    } else {
        parts.push(part("title-app", "Kybernetra".into()).font_weight(FontWeight::SEMIBOLD));
    }
    let mut crumbs = h_flex().flex_1().min_w_0().gap(px(8.)).overflow_hidden();
    for (ix, part) in parts.into_iter().enumerate() {
        if ix > 0 {
            crumbs = crumbs.child(div().flex_none().text_color(dim).child("\u{203a}"));
        }
        crumbs = crumbs.child(part);
    }
    TitleBar::new()
        .h(px(TITLE_BAR))
        .pl(px(TITLE_BAR_START))
        .pr(px(14.))
        .bg(transparent_black())
        .border_color(transparent_black())
        // The kit does not shrink what the bar holds, so a long name is cut only
        // in a row that knows its width.
        .child(
            h_flex()
                .w(window.viewport_size().width - px(TITLE_BAR_SIDES))
                .gap(px(14.))
                .child(crumbs)
                .children(state.map(|(text, level)| {
                    h_flex()
                        .debug_selector(|| "title-state".into())
                        .flex_none()
                        .gap(px(6.))
                        .text_color(dim)
                        .child(symbol(level, cx))
                        .child(text)
                }))
                .child(help),
        )
}

/// Holds the view, opaque: a wallpaper must not tint what is read there.
pub(crate) fn card(cx: &App) -> Div {
    h_flex()
        .debug_selector(|| "card".into())
        .flex_1()
        .min_w_0()
        .h_full()
        .items_stretch()
        // Children are not clipped to the round corners, so they keep off them.
        .p(px(3.))
        .bg(cx.theme().background)
        .border_1()
        .border_color(cx.theme().border)
        .rounded(px(10.))
        .overflow_hidden()
}

/// The keys that work now, over the view and its bottom edge: making room for
/// them would resize a terminal. Clicks go through.
pub(crate) fn key_hints(keys: Vec<(&'static str, &'static str)>, bottom: Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    h_flex()
        .absolute()
        .left_0()
        .right_0()
        .bottom(bottom)
        .px(px(14.))
        .justify_center()
        .child(
            h_flex()
                .debug_selector(|| "key-hints".into())
                .min_w_0()
                .flex_wrap()
                .justify_center()
                .gap_x(px(14.))
                .gap_y(px(4.))
                .px(px(14.))
                .py(px(8.))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .rounded(px(10.))
                .shadow_lg()
                .text_size(SMALL)
                .children(keys.into_iter().map(|(press, does)| {
                    h_flex()
                        .flex_none()
                        .gap(px(5.))
                        .child(key(press, muted))
                        .child(does)
                })),
        )
}
