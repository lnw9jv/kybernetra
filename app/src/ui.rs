//! The small parts every view is made of.

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::{
    App, ClickEvent, Context, Div, FontWeight, Hsla, InteractiveElement as _, ParentElement as _,
    Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px, rgb,
};
use kybernetra::health::Level;

use crate::shell::Shell;
use crate::theme::palette;

/// The size of all ordinary text.
pub(crate) const TEXT: gpui_kit::Pixels = px(13.);
/// Column heads, group heads and key hints.
pub(crate) const SMALL: gpui_kit::Pixels = px(11.);

const NEUTRAL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="3.4" fill="none" stroke="black" stroke-width="1.4"/></svg>"#;
const GOOD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4" fill="black"/></svg>"#;
const WARNING: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M5 .6 9.800 9.400H.2z" fill="black"/></svg>"#;
const BAD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M1.500 1.500l7 7m0-7l-7 7" fill="none" stroke="black" stroke-width="2.200"/></svg>"#;

/// Differs in shape too, so that colour is never all there is to tell by.
pub(crate) fn symbol(level: Level, cx: &App) -> Icon {
    let shape = match level {
        Level::Neutral => NEUTRAL,
        Level::Good => GOOD,
        Level::Warning => WARNING,
        Level::Bad => BAD,
    };
    Icon::default()
        .data(shape)
        .size(px(9.))
        .text_color(palette(cx).level(level))
}

/// A line that tells how something is.
pub(crate) fn note(
    id: &'static str,
    level: Level,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let background = match level {
        Level::Warning => Some(palette(cx).warning_background),
        Level::Bad => Some(palette(cx).bad_background),
        Level::Neutral | Level::Good => None,
    };
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .items_start()
        .gap_2()
        .px(px(14.))
        .py(px(6.))
        .when_some(background, |note, color| note.bg(rgb(color)))
        .text_color(if level == Level::Neutral {
            theme.muted_foreground
        } else {
            theme.foreground
        })
        .child(div().flex_none().pt(px(5.)).child(symbol(level, cx)))
        .child(
            div()
                .debug_selector(move || format!("{id}-text"))
                .flex_1()
                .min_w_0()
                .child(text.into()),
        )
}

/// What to press for it.
pub(crate) fn key(label: &'static str, color: Hsla) -> Div {
    div()
        .flex_none()
        .px(px(4.))
        .border_1()
        .border_color(color.opacity(0.35))
        .rounded(px(4.))
        .text_size(SMALL)
        .line_height(px(15.))
        .text_color(color)
        .child(label)
}

/// `does` names the button where it is not seen: in its tooltip, with the key for
/// it, and to a screen reader. The button itself shows no key: `?` lists them all.
fn base(id: &'static str, does: SharedString, keys: Option<&'static str>) -> Stateful<Div> {
    let tip = keys.map(|keys| SharedString::from(format!("{does} ({keys})")));
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(does)
        .flex_none()
        .gap(px(5.))
        .min_h(px(26.))
        .border_1()
        .rounded(px(6.))
        .cursor_pointer()
        .when_some(tip, |button, tip| {
            button.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
}

fn icon(name: IconName) -> Icon {
    Icon::new(name).size(px(14.))
}

pub(crate) fn button(
    id: &'static str,
    name: IconName,
    label: impl Into<SharedString>,
    keys: Option<&'static str>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = theme.list_hover;
    let label = label.into();
    base(id, label.clone(), keys)
        .px(px(8.))
        .bg(rgb(palette(cx).raised))
        .border_color(theme.border)
        .hover(move |button| button.bg(hover))
        .child(icon(name).text_color(theme.muted_foreground))
        .child(div().min_w_0().child(label))
}

/// For the main step, at most one on screen: the one that writes. `target` is
/// where to.
pub(crate) fn main_button(
    id: &'static str,
    label: &'static str,
    target: String,
    keys: &'static str,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let does = format!("{label} {target}").into();
    let label = h_flex()
        .gap(px(4.))
        .child(label)
        .child(keep_end(div().max_w(px(180.))).child(target));
    base(id, does, Some(keys))
        .px(px(9.))
        .bg(theme.primary)
        .border_color(theme.primary)
        .text_color(theme.primary_foreground)
        .font_weight(FontWeight::SEMIBOLD)
        .child(icon(IconName::Check))
        .child(label)
}

/// Only the first of a double click: by the second a warning may be up that
/// nobody has read, or something else be in the place of what was clicked.
pub(crate) fn once(
    press: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
) -> impl Fn(&mut Shell, &ClickEvent, &mut Window, &mut Context<Shell>) + 'static {
    move |shell, click, window, cx| {
        if click.click_count() <= 1 {
            press(shell, window, cx);
        }
    }
}

/// Only an icon, for what every app has and nobody needs to read. What sends or
/// drops something says so in words.
pub(crate) fn icon_button(
    id: &'static str,
    name: IconName,
    does: &'static str,
    keys: Option<&'static str>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = theme.list_hover;
    // A button without a key of its own still has to tell what it is.
    base(id, does.into(), keys)
        .when(keys.is_none(), |button| {
            button.tooltip(move |window, cx| Tooltip::new(does).build(window, cx))
        })
        .w(px(28.))
        .justify_center()
        .border_color(gpui_kit::transparent_black())
        .text_color(theme.muted_foreground)
        .hover(move |button| button.bg(hover))
        .child(icon(name))
}

/// What a view is of: the object, over its full target. Names have no limit,
/// so `target` scrolls.
pub(crate) fn subject(name: impl Into<SharedString>, target: Stateful<Div>, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name.into()),
        )
        .child(target.text_color(cx.theme().muted_foreground))
}

/// One line that keeps its end when cut. Contexts of a cloud provider begin
/// alike, and only the end tells production from staging.
pub(crate) fn keep_end<E: Styled>(line: E) -> E {
    line.min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_start()
}

/// The top of a view.
pub(crate) fn view_head(cx: &App) -> Div {
    h_flex()
        .flex_none()
        .gap(px(8.))
        .px(px(14.))
        .py(px(10.))
        .border_b_1()
        .border_color(cx.theme().border)
}
