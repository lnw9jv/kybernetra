//! One object's YAML, read-only: what the view holds and how it is drawn.
//! `shell` opens and closes it and owns the keys.

use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, relative,
};
use kybernetra::manifest::Manifest;
use kybernetra::topology::{ObjectRef, TopologyError};

use crate::shell::{Shell, YamlClose, outlined_button};
use crate::topology::error_text;

/// What the YAML view says, readable without a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YamlSummary {
    pub header: String,
    pub status: Option<String>,
    pub text: String,
}

/// What was read, and the editor showing it.
struct Shown {
    manifest: Manifest,
    revealed: bool,
    editor: Entity<EditorState>,
}

pub(crate) struct YamlPane {
    /// Never changes: the view is of this object until it closes.
    pub object: ObjectRef,
    context: String,
    /// Opened from the details panel, which gets the keys back.
    pub from_details: bool,
    /// `None` while it is being read.
    result: Option<Result<Shown, TopologyError>>,
    /// Dropping it cancels the read.
    pub task: Option<Task<()>>,
}

impl YamlPane {
    pub fn new(context: String, object: ObjectRef, from_details: bool) -> Self {
        YamlPane {
            object,
            context,
            from_details,
            result: None,
            task: None,
        }
    }

    pub fn loading(&mut self) {
        self.result = None;
    }

    pub fn loaded(
        &mut self,
        result: Result<Manifest, TopologyError>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.result = Some(result.map(|manifest| Shown {
            editor: editor(
                manifest.masked.as_ref().unwrap_or(&manifest.text),
                window,
                cx,
            ),
            manifest,
            revealed: false,
        }));
    }

    pub fn editor(&self) -> Option<&Entity<EditorState>> {
        Some(&self.result.as_ref()?.as_ref().ok()?.editor)
    }

    /// Shows or hides a Secret's values. Does nothing for anything else.
    pub fn reveal(&mut self, window: &mut Window, cx: &mut App) {
        let Some(Ok(shown)) = &mut self.result else {
            return;
        };
        let Some(masked) = &shown.manifest.masked else {
            return;
        };
        shown.revealed = !shown.revealed;
        let text = if shown.revealed {
            &shown.manifest.text
        } else {
            masked
        };
        shown.editor = editor(text, window, cx);
    }

    fn header(&self) -> String {
        let place = if self.object.resource.namespaced {
            format!("Namespace {}", self.object.namespace)
        } else {
            "cluster-wide".into()
        };
        let (kind, name) = (&self.object.resource.kind, &self.object.name);
        format!("Cluster {}   {place}   {kind} {name}", self.context)
    }

    fn status(&self) -> Option<String> {
        match &self.result {
            None => Some("Loading\u{2026}".into()),
            Some(Err(error)) => Some(error_text(error)),
            Some(Ok(_)) => None,
        }
    }

    pub fn summary(&self, cx: &App) -> YamlSummary {
        YamlSummary {
            header: self.header(),
            status: self.status(),
            text: self
                .editor()
                .map_or_else(String::new, |editor| editor.read(cx).value().to_string()),
        }
    }

    pub fn render(&self, cx: &mut Context<Shell>) -> Div {
        let (muted, border, hover) = {
            let theme = cx.theme();
            (theme.muted_foreground, theme.border, theme.list_hover)
        };
        let close = outlined_button("yaml-close", "Close", border, hover)
            .on_click(cx.listener(|this, _, window, cx| this.yaml_close(&YamlClose, window, cx)));
        let secret = match &self.result {
            Some(Ok(shown)) => shown.manifest.masked.as_ref().map(|_| shown.revealed),
            _ => None,
        };
        let reveal = secret.map(|revealed| {
            let label = if revealed {
                "Hide values"
            } else {
                "Show values"
            };
            outlined_button("yaml-reveal", label, border, hover)
                .on_click(cx.listener(|this, _, window, cx| this.reveal_yaml(window, cx)))
        });
        let note = |text: String| {
            div()
                .debug_selector(|| "yaml-status".into())
                .px_3()
                .py_1()
                .text_color(muted)
                .child(text)
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .border_b_1()
                    .border_color(border)
                    .child(close)
                    .children(reveal)
                    .child(div().flex_1().min_w_0().child(self.header())),
            )
            .child(note(self.status().unwrap_or_else(|| {
                "Read when opened. Not shown: status, and metadata the server sets.".into()
            })))
            .children(self.editor().map(|editor| {
                div().flex_1().min_h_0().child(
                    Editor::new(editor)
                        .readonly(true)
                        .bordered(false)
                        .h(relative(1.)),
                )
            }))
    }
}

fn editor(text: &str, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    let text = text.to_owned();
    cx.new(|cx| {
        EditorState::new(window, cx)
            .language("yaml")
            .default_value(text)
    })
}
