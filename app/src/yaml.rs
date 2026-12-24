//! One object's YAML: read, edited as a draft, and compared with what the
//! server says it would store. `shell` opens and closes it and owns the keys.

use std::fmt;
use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::diff::{Diff, DiffFile, DiffParseError, DiffState};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    div, relative,
};
use kybernetra::manifest::{DraftError, Manifest, Review};
use kybernetra::topology::{ObjectRef, TopologyError};

use crate::shell::{Shell, YamlBack, YamlClose, YamlEdit, YamlReview, outlined_button};
use crate::topology::error_text;

/// What the YAML view says, readable without a window.
#[derive(Clone, PartialEq, Eq)]
pub struct YamlSummary {
    pub header: String,
    pub status: Option<String>,
    pub text: String,
    pub stage: Stage,
    /// The difference on screen, as a patch.
    pub diff: Option<String>,
}

/// Never the text or the diff, as for [`Manifest`].
impl fmt::Debug for YamlSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("YamlSummary")
            .field("header", &self.header)
            .field("status", &self.status)
            .field("text_bytes", &self.text.len())
            .field("stage", &self.stage)
            .field("diff_bytes", &self.diff.as_ref().map(String::len))
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    View,
    Edit,
    Review,
}

/// A way out of a draft. The same one twice in a row discards it, but holding
/// its key down does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Leave {
    Back,
    Close,
    SwitchContext,
    Reconnect,
    Quit,
}

/// What was read, and the editor showing it or the draft.
struct Shown {
    /// What the text began as. A draft is reviewed against it.
    manifest: Manifest,
    revealed: bool,
    editor: Entity<EditorState>,
    draft: Option<Draft>,
}

struct Draft {
    /// Why the last review failed, until the text changes.
    problem: Option<String>,
    /// Asked to leave this way, and warned. Only until the next step.
    leaving: Option<Leave>,
    /// The key that asked was released since.
    let_go: bool,
    review: Option<Reviewing>,
    _changes: Subscription,
}

enum Reviewing {
    Asking,
    /// What the server would store differs from what is there by `diff`.
    Done {
        diff: Option<Difference>,
        notes: Vec<String>,
    },
    /// Someone changed the object: `diff` is what they did.
    Changed {
        now: Manifest,
        diff: Option<Difference>,
    },
}

struct Difference {
    patch: String,
    state: Entity<DiffState>,
}

pub(crate) struct YamlPane {
    /// Never changes: the view is of this object until it closes.
    pub object: ObjectRef,
    context: String,
    /// Opened from the details panel, which gets the keys back.
    pub from_details: bool,
    /// `None` while it is being read.
    result: Option<Result<Shown, TopologyError>>,
    /// Why `e` did nothing.
    notice: Option<&'static str>,
    /// Dropping it cancels the read or the dry run.
    pub task: Option<Task<()>>,
}

impl YamlPane {
    pub fn new(context: String, object: ObjectRef, from_details: bool) -> Self {
        YamlPane {
            object,
            context,
            from_details,
            result: None,
            notice: None,
            task: None,
        }
    }

    pub fn loading(&mut self) {
        self.notice = None;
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
            draft: None,
        }));
    }

    pub fn editor(&self) -> Option<&Entity<EditorState>> {
        Some(&self.result.as_ref()?.as_ref().ok()?.editor)
    }

    /// Shows or hides a Secret's values. Does nothing for anything else.
    pub fn reveal(&mut self, window: &mut Window, cx: &mut App) {
        self.notice = None;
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

    fn shown(&mut self) -> Option<&mut Shown> {
        self.result.as_mut()?.as_mut().ok()
    }

    fn draft(&self) -> Option<&Draft> {
        self.result.as_ref()?.as_ref().ok()?.draft.as_ref()
    }

    pub fn stage(&self) -> Stage {
        match self.draft() {
            None => Stage::View,
            Some(Draft { review: None, .. }) => Stage::Edit,
            Some(_) => Stage::Review,
        }
    }

    /// Makes the text editable.
    pub fn edit(&mut self, cx: &mut Context<Shell>) {
        let Some(shown) = self.shown() else {
            return;
        };
        if shown.draft.is_some() {
            return;
        }
        if shown.manifest.masked.is_some() && !shown.revealed {
            // Or the draft would be of the placeholders.
            self.notice = Some("Press v to show the values before editing.");
            return;
        }
        let changes = cx.subscribe(&shown.editor, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.draft_changed(cx);
            }
        });
        shown.draft = Some(Draft {
            problem: None,
            leaving: None,
            let_go: false,
            review: None,
            _changes: changes,
        });
    }

    /// The text moved on from whatever was said about it.
    pub fn draft_changed(&mut self) {
        if let Some(draft) = self.shown().and_then(|shown| shown.draft.as_mut()) {
            draft.problem = None;
            draft.leaving = None;
        }
    }

    /// Whether `how` may go ahead: there is no changed draft, or the user was
    /// just warned about leaving it this way.
    pub fn may_leave(&mut self, how: Leave, cx: &App) -> bool {
        let Some(shown) = self.shown() else {
            return true;
        };
        let changed = shown.editor.read(cx).value().as_ref() != shown.manifest.text;
        let Some(draft) = shown.draft.as_mut().filter(|_| changed) else {
            return true;
        };
        if draft.leaving == Some(how) {
            return draft.let_go;
        }
        draft.leaving = Some(how);
        draft.let_go = false;
        false
    }

    /// The key was released that asks for the ways out in `of`, so its next
    /// press is a new one.
    pub fn let_go(&mut self, of: impl Fn(Leave) -> bool) {
        if let Some(draft) = self.shown().and_then(|shown| shown.draft.as_mut())
            && draft.leaving.is_some_and(of)
        {
            draft.let_go = true;
        }
    }

    /// The base and the draft to review, once: a running review is not repeated.
    pub fn ask(&mut self, cx: &App) -> Option<(Manifest, String)> {
        let shown = self.shown()?;
        let draft = shown
            .draft
            .as_mut()
            .filter(|draft| draft.review.is_none())?;
        draft.problem = None;
        draft.leaving = None;
        draft.review = Some(Reviewing::Asking);
        let text = shown.editor.read(cx).value().to_string();
        Some((shown.manifest.clone(), text))
    }

    pub fn reviewed(&mut self, result: Result<Review, DraftError>, cx: &mut App) {
        let Some(shown) = self.shown() else { return };
        let Some(draft) = shown.draft.as_mut() else {
            return;
        };
        let before = &shown.manifest.text;
        let review = match result {
            Ok(Review { after, notes }) => difference(before, &after.text, cx)
                .map(|diff| Reviewing::Done { diff, notes })
                .map_err(|_| None),
            Err(DraftError::Changed(now)) => difference(before, &now.text, cx)
                .map(|diff| Reviewing::Changed { diff, now })
                .map_err(|_| None),
            Err(error) => Err(Some(error)),
        };
        draft.leaving = None;
        draft.review = match review {
            Ok(review) => Some(review),
            Err(error) => {
                draft.problem = Some(match error {
                    // Never a review that shows nothing: it is what gets approved.
                    None => "The difference could not be shown. Nothing was saved.".into(),
                    Some(DraftError::Invalid { line: None, reason }) => {
                        format!("Not sent: {reason}.")
                    }
                    Some(DraftError::Invalid {
                        line: Some(line),
                        reason,
                    }) => format!("Not sent. Line {line}: {reason}."),
                    Some(DraftError::Rejected(reason)) => {
                        format!("The server refused it: {reason}")
                    }
                    Some(DraftError::Read(error)) => error_text(&error),
                    Some(DraftError::Changed(_)) => unreachable!("matched above"),
                });
                None
            }
        };
    }

    /// Goes on with the same draft on top of what the object is now.
    pub fn continue_draft(&mut self) {
        let Some(shown) = self.shown() else { return };
        if let Some(draft) = &mut shown.draft
            && let Some(Reviewing::Changed { .. }) = draft.review
            && let Some(Reviewing::Changed { now, .. }) = draft.review.take()
        {
            draft.leaving = None;
            shown.manifest = now;
        }
    }

    /// One step back: from the review to the draft, from the draft to the text
    /// as it was read.
    pub fn back(&mut self, window: &mut Window, cx: &mut App) {
        self.notice = None;
        if self.stage() == Stage::Edit && !self.may_leave(Leave::Back, cx) {
            return;
        }
        let Some(shown) = self.shown() else { return };
        let Some(draft) = &mut shown.draft else {
            return;
        };
        if draft.review.take().is_some() {
            draft.leaving = None;
            self.task = None; // nobody waits for the answer any more
        } else {
            shown.draft = None;
            shown.editor = editor(&shown.manifest.text, window, cx);
        }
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
        let shown = match &self.result {
            None => return Some("Loading\u{2026}".into()),
            Some(Err(error)) => return Some(error_text(error)),
            Some(Ok(shown)) => shown,
        };
        let Some(draft) = &shown.draft else {
            return self.notice.map(str::to_owned);
        };
        if let Some(how) = draft.leaving {
            let key = match how {
                Leave::Back => "Esc or Discard",
                Leave::Close => "Close",
                Leave::SwitchContext => "Cmd-K",
                Leave::Reconnect => "Cmd-R",
                Leave::Quit => "Cmd-Q or close the window",
            };
            return Some(format!(
                "This draft has changes. {key} again discards them."
            ));
        }
        if let Some(problem) = &draft.problem {
            return Some(problem.clone());
        }
        Some(match &draft.review {
            None if shown.manifest.masked.is_some() => {
                "Draft. Values in data must be base64. Cmd-Enter asks the server what it would \
                 store; nothing is saved."
                    .into()
            }
            None => "Draft. Cmd-Enter asks the server what it would store; nothing is saved. \
                     Comments and formatting are not kept."
                .into(),
            Some(Reviewing::Asking) => "Asking the server\u{2026}".into(),
            Some(Reviewing::Done { diff: None, .. }) => {
                "Dry run: the server would change nothing.".into()
            }
            Some(Reviewing::Done { notes, .. }) => [
                "Dry run: this is what would change. Nothing was saved; applying is not built yet."
                    .to_owned(),
            ]
            .into_iter()
            .chain(notes.iter().cloned())
            .collect::<Vec<_>>()
            .join("   "),
            Some(Reviewing::Changed { .. }) => {
                "Someone changed this object since you began. This is what they did. Press n to go \
                 on with your draft: it is not merged, so check that the next review keeps their \
                 change. Esc returns to the draft."
                    .into()
            }
        })
    }

    fn difference(&self) -> Option<&Difference> {
        match self.draft()?.review.as_ref()? {
            Reviewing::Done { diff, .. } | Reviewing::Changed { diff, .. } => diff.as_ref(),
            Reviewing::Asking => None,
        }
    }

    pub fn summary(&self, cx: &App) -> YamlSummary {
        YamlSummary {
            header: self.header(),
            status: self.status(),
            text: self
                .editor()
                .map_or_else(String::new, |editor| editor.read(cx).value().to_string()),
            stage: self.stage(),
            diff: self.difference().map(|diff| diff.patch.clone()),
        }
    }

    pub fn render(&self, cx: &mut Context<Shell>) -> Div {
        let (muted, border, hover) = {
            let theme = cx.theme();
            (theme.muted_foreground, theme.border, theme.list_hover)
        };
        let close = outlined_button("yaml-close", "Close", border, hover).on_click(cx.listener(
            |this, _, window, cx| {
                this.yaml_close(&YamlClose, window, cx);
                this.let_go(|how| how == Leave::Close); // a click holds nothing down
            },
        ));
        let button = |id, label| outlined_button(id, label, border, hover);
        let stage = self.stage();
        let step = match (stage, self.draft().and_then(|draft| draft.review.as_ref())) {
            (Stage::View, _) => self.editor().map(|_| {
                button("yaml-edit", "Edit").on_click(
                    cx.listener(|this, _, window, cx| this.yaml_edit(&YamlEdit, window, cx)),
                )
            }),
            (Stage::Edit, _) => Some(button("yaml-review", "Review").on_click(
                cx.listener(|this, _, window, cx| this.yaml_review(&YamlReview, window, cx)),
            )),
            (Stage::Review, Some(Reviewing::Changed { .. })) => Some(
                button("yaml-continue", "Go on with the draft")
                    .on_click(cx.listener(|this, _, window, cx| this.continue_draft(window, cx))),
            ),
            (Stage::Review, _) => None,
        };
        let back = (stage != Stage::View).then(|| {
            let label = if stage == Stage::Edit {
                "Discard"
            } else {
                "Back"
            };
            button("yaml-back", label).on_click(cx.listener(|this, _, window, cx| {
                this.yaml_back(&YamlBack, window, cx);
                this.let_go(|how| how == Leave::Back);
            }))
        });
        let secret = match &self.result {
            Some(Ok(shown)) if shown.draft.is_none() => {
                shown.manifest.masked.as_ref().map(|_| shown.revealed)
            }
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
                    .children(back)
                    .children(step)
                    .child(div().flex_1().min_w_0().child(self.header())),
            )
            .child(note(self.status().unwrap_or_else(|| {
                "Read when opened. Not shown: status, and metadata the server sets.".into()
            })))
            .child(div().flex_1().min_h_0().children(match stage {
                Stage::Review => self.difference().map(|diff| {
                    Diff::new(&diff.state)
                        .header_visible(false)
                        // A change far to the right would be off screen.
                        .soft_wrap(true)
                        .size_full()
                        .into_any_element()
                }),
                _ => self.editor().map(|editor| {
                    Editor::new(editor)
                        .readonly(stage == Stage::View)
                        .bordered(false)
                        .h(relative(1.))
                        .into_any_element()
                }),
            }))
    }
}

/// `None` when the texts are the same.
fn difference(
    before: &str,
    after: &str,
    cx: &mut App,
) -> Result<Option<Difference>, DiffParseError> {
    let (before, after) = (visible(before), visible(after));
    if before == after {
        return Ok(None);
    }
    // This runs on the UI thread. Out of time, the difference is longer than it
    // need be, not wrong.
    let patch = patch(&before, &after, Duration::from_millis(200));
    let files = DiffFile::parse(&patch)?;
    let state = cx.new(|cx| {
        // JSON is often kept on one line. This is worked out in the background,
        // but takes four times as long for twice the length.
        DiffState::new(files, cx).with_inline_max_line_length(50_000)
    });
    Ok(Some(Difference { patch, state }))
}

/// A unified diff. The hunk headers are written here: `similar` 2.7.0 takes
/// them from a hunk's first and last operation, whose positions may be off, and
/// a patch that miscounts its lines cannot be drawn.
fn patch(before: &str, after: &str, timeout: Duration) -> String {
    let side = |ranges: Vec<Range<usize>>| {
        let lines: usize = ranges.iter().map(Range::len).sum();
        // An operation without lines on this side does not know its place.
        let first = ranges.iter().find(|range| !range.is_empty());
        format!("{},{lines}", first.map_or(0, |range| range.start + 1))
    };
    let diff = similar::TextDiff::configure()
        .timeout(timeout)
        .diff_lines(before, after);
    let mut patch = "--- a/object.yaml\n+++ b/object.yaml\n".to_owned();
    for hunk in diff.unified_diff().iter_hunks() {
        let old = side(hunk.ops().iter().map(|op| op.old_range()).collect());
        let new = side(hunk.ops().iter().map(|op| op.new_range()).collect());
        let hunk = hunk.to_string();
        let lines = hunk.split_once('\n').map_or("", |(_header, lines)| lines);
        patch.push_str(&format!("@@ -{old} +{new} @@\n{lines}"));
    }
    patch
}

/// Marks characters that show as nothing, or turn the text around them, so
/// that a review reads as what is stored.
fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        match c {
            '\n' => out.push(c),
            // Text that looks like a mark is marked itself.
            '<' if text[at..].starts_with("<U+") => out.push_str("<U+003C>"),
            // Spaces that are not a space, blank letters, direction, variants, tags.
            '\u{a0}'
            | '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{1680}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{2000}'..='\u{200f}'
            | '\u{2028}'..='\u{202f}'
            | '\u{205f}'..='\u{206f}'
            | '\u{3000}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}' => out.push_str(&format!("<U+{:04X}>", c as u32)),
            c if c.is_control() => out.push_str(&format!("<U+{:04X}>", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn editor(text: &str, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    let text = text.to_owned();
    cx.new(|cx| {
        EditorState::new(window, cx)
            .language("yaml")
            .default_value(text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::diff::DiffSide;

    /// Repeated lines and running out of time are what `similar` miscounts.
    #[test]
    fn every_patch_can_be_drawn_with_its_lines_in_place() {
        let mut seed = 7_u64;
        let mut random = move |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let pool = [
            "",
            "  }",
            "  deny all;",
            "  - name: x",
            "--- a",
            "@@ -1 +1 @@",
        ];
        for round in 0..5_000 {
            let mut lines: Vec<String> = (0..random(40))
                .map(|i| match random(pool.len() + 2) {
                    n if n < pool.len() => pool[n].into(),
                    _ => format!("  k{i}: v"),
                })
                .collect();
            let text = |lines: &[String]| lines.iter().map(|l| format!("{l}\n")).collect();
            let before: String = text(&lines);
            for _ in 0..=random(6) {
                let at = random(lines.len() + 1);
                if at < lines.len() && random(2) == 0 {
                    lines.remove(at);
                } else {
                    lines.insert(at, pool[random(pool.len())].into());
                }
            }
            let after: String = text(&lines);
            if before == after {
                continue;
            }
            let timeout = Duration::from_millis(if round % 2 == 0 { 200 } else { 0 });
            let patch = patch(&before, &after, timeout);
            let files = DiffFile::parse(&patch).unwrap_or_else(|e| panic!("{e:?}\n{patch}"));
            for (at, line) in files[0].source_lines() {
                let source = match at.side() {
                    DiffSide::Original => &before,
                    DiffSide::Modified => &after,
                };
                let expected = source.lines().nth(at.line() - 1);
                assert_eq!(Some(line.trim_end_matches('\n')), expected, "{patch}");
            }
        }
    }
}
