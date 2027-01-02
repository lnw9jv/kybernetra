//! One object's YAML: read, edited as a draft, and compared with what the
//! server says it would store. `shell` opens and closes it and owns the keys.

use std::fmt;
use std::ops::Range;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::diff::{Diff, DiffFile, DiffParseError, DiffState};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px, relative,
    rems,
};
use kybernetra::cluster::{Access, Revision};
use kybernetra::health::Level;
use kybernetra::manifest::{ApplyError, DraftError, Manifest, Review, Reviewed};
use kybernetra::topology::{ObjectRef, TopologyError};
use kybernetra_cluster::policy::refusal;
use kybernetra_cluster::settings::Store;

use crate::policy;
use crate::shell::{Shell, YamlApply, YamlBack, YamlClose, YamlEdit, YamlReview, target_text};
use crate::topology::error_text;
use crate::ui::{button, icon_button, main_button, note, once, subject, view_head};

/// What the YAML view says, readable without a window.
#[derive(Clone, PartialEq, Eq)]
pub struct YamlSummary {
    pub header: String,
    pub status: Option<String>,
    pub level: Level,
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
    problem: Option<(Level, String)>,
    /// Why a privileged step was refused, until the policy changes or the next review.
    policy: Option<String>,
    /// Asked to leave this way, and warned. Only until the next step.
    leaving: Option<Leave>,
    /// The key that asked was released since.
    let_go: bool,
    /// Cmd was not released since Cmd-Enter asked for the review or applied it,
    /// or was pressed while the review was awaited. Held on, it does not approve
    /// what it brought up, nor ask again after a failure.
    held: bool,
    review: Option<Reviewing>,
    _changes: Subscription,
}

enum Reviewing {
    /// About this draft.
    Asking(String),
    /// What the server would store, `after`, differs from what is there by
    /// `diff`. Approving it sends `draft`, whatever became of the editor.
    Done {
        draft: String,
        after: Manifest,
        diff: Option<Difference>,
        notes: Vec<String>,
        revision: Revision,
    },
    /// Approved and sent. It cannot be called back.
    Applying { after: Manifest, diff: Difference },
    /// Someone changed the object: `diff` is what they did.
    Changed {
        now: Manifest,
        diff: Option<Difference>,
        /// Why it is not known whether an apply had a part in it.
        lost: Option<String>,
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
    /// Why `e` did nothing, or how an apply ended.
    notice: Option<(Level, String)>,
    /// Why a privileged step was refused, until the policy changes.
    policy: Option<String>,
    /// Dropping it cancels the read or the dry run, but perhaps not an apply.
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
            policy: None,
            task: None,
        }
    }

    pub fn loading(&mut self) {
        self.notice = None;
        self.policy = None;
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
        self.policy = None;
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
    pub fn edit(&mut self, access: &Access, store: &Store, cx: &mut Context<Shell>) {
        if !matches!(access, Access::Writable(_)) {
            self.policy = Some(policy::words(access, store));
            return;
        }
        let policy = self.policy.take();
        let Some(shown) = self.shown() else {
            return;
        };
        if shown.draft.is_some() {
            return;
        }
        if shown.manifest.masked.is_some() && !shown.revealed {
            // Or the draft would be of the placeholders.
            let text = "Choose Show values before editing.";
            self.notice = Some((Level::Neutral, text.into()));
            return;
        }
        let changes = cx.subscribe(&shown.editor, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.draft_changed(cx);
            }
        });
        shown.draft = Some(Draft {
            problem: None,
            policy,
            leaving: None,
            let_go: false,
            held: false,
            review: None,
            _changes: changes,
        });
    }

    /// A policy change clears what was said about the policy, and says the new
    /// notice where the sidebar is hidden.
    pub fn policy_changed(&mut self, notice: Option<String>) {
        self.policy = None;
        let Some(Ok(shown)) = &mut self.result else {
            self.policy = notice;
            return;
        };
        match &mut shown.draft {
            Some(draft) => {
                if notice.is_some() {
                    draft.leaving = None; // or its warning would hide this
                }
                draft.policy = notice;
            }
            None => self.policy = notice,
        }
    }

    /// A newer access: a review that no longer holds is withdrawn, keeping the
    /// draft. Returns whether a review was withdrawn.
    pub fn access_changed(&mut self, access: &Access) -> bool {
        let Some(Ok(shown)) = &mut self.result else {
            return false;
        };
        let Some(draft) = &mut shown.draft else {
            return false;
        };
        let withdraw = match draft.review.as_ref() {
            Some(Reviewing::Asking(_)) => !matches!(access, Access::Writable(_)),
            Some(Reviewing::Done { revision, .. }) => {
                !matches!(access, Access::Writable(seen) if seen == revision)
            }
            _ => false,
        };
        if !withdraw {
            return false;
        }
        draft.review = None;
        draft.leaving = None;
        draft.policy = Some(format!(
            "{} The review was withdrawn; your draft is kept.",
            refusal(access)
        ));
        self.task = None;
        true
    }

    /// Whether `text` is what the view says now.
    pub fn says(&self, text: &str) -> bool {
        self.status().as_deref() == Some(text)
    }

    /// Clears the warning that turning read-only on may end terminals, if that
    /// is what is shown.
    pub fn clear_turn_on_warning(&mut self) {
        let warning = policy::TURN_ON_WARNING;
        if self.policy.as_deref() == Some(warning) {
            self.policy = None;
        }
        if let Some(Ok(shown)) = &mut self.result
            && let Some(draft) = &mut shown.draft
            && draft.policy.as_deref() == Some(warning)
        {
            draft.policy = None;
        }
    }

    /// The text moved on from whatever was said about it.
    pub fn draft_changed(&mut self) {
        if let Some(draft) = self.shown().and_then(|shown| shown.draft.as_mut()) {
            draft.problem = None;
            draft.leaving = None;
        }
    }

    /// Whether leaving would lose a changed draft, or the answer to an apply.
    pub fn is_at_stake(&self, cx: &App) -> bool {
        let Some(Ok(shown)) = &self.result else {
            return false;
        };
        shown.draft.as_ref().is_some_and(|draft| {
            matches!(draft.review, Some(Reviewing::Applying { .. }))
                || shown.editor.read(cx).value().as_ref() != shown.manifest.text
        })
    }

    /// Whether `how` may go ahead: nothing is at stake, or the user was just
    /// warned about leaving it this way.
    pub fn may_leave(&mut self, how: Leave, cx: &App) -> bool {
        if !self.is_at_stake(cx) {
            return true;
        }
        let Some(draft) = self.shown().and_then(|shown| shown.draft.as_mut()) else {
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

    /// The user stays after all, so the next try to leave warns again.
    pub fn stay(&mut self) {
        if let Some(draft) = self.shown().and_then(|shown| shown.draft.as_mut()) {
            draft.leaving = None;
        }
    }

    /// What choosing another context would lose, once that was tried.
    pub fn switch_warning(&self) -> Option<String> {
        let leaving = self.draft()?.leaving == Some(Leave::SwitchContext);
        leaving.then(|| self.status()).flatten()
    }

    /// Cmd is up, so its next press is a new one.
    pub fn cmd_up(&mut self) {
        // A context is chosen with Enter or a click, in the menu.
        self.let_go(|how| !matches!(how, Leave::Back | Leave::SwitchContext));
        if let Some(draft) = self.shown().and_then(|shown| shown.draft.as_mut()) {
            draft.held = false;
        }
    }

    /// The base and the draft to review, once: a running review is not repeated.
    pub fn ask(&mut self, cx: &App) -> Option<(Manifest, String)> {
        let shown = self.shown()?;
        let draft = shown
            .draft
            .as_mut()
            .filter(|draft| draft.review.is_none())
            // A key still down from before must not wipe out why that failed.
            .filter(|draft| !draft.held || (draft.policy.is_none() && draft.problem.is_none()))?;
        draft.policy = None;
        draft.leaving = None;
        draft.held = true;
        let text = shown.editor.read(cx).value().to_string();
        draft.review = Some(Reviewing::Asking(text.clone()));
        Some((shown.manifest.clone(), text))
    }

    pub fn reviewed(&mut self, result: Result<Reviewed, DraftError>, cx: &mut App) {
        let Some(shown) = self.shown() else { return };
        let Some(draft) = shown.draft.as_mut() else {
            return;
        };
        if let Err(DraftError::ReadOnly(access)) = &result {
            draft.review = None;
            draft.leaving = None;
            draft.policy = Some(refusal(access));
            return;
        }
        let before = &shown.manifest.text;
        let review = match result {
            Ok(Reviewed {
                review: Review { after, notes },
                revision,
            }) => {
                let Some(Reviewing::Asking(draft)) = draft.review.take() else {
                    return;
                };
                difference(before, &after.text, cx)
                    .map(|diff| Reviewing::Done {
                        draft,
                        after,
                        diff,
                        notes,
                        revision,
                    })
                    .map_err(|_| None)
            }
            Err(DraftError::Changed(now)) => difference(before, &now.text, cx)
                .map(|diff| Reviewing::Changed {
                    diff,
                    now,
                    lost: None,
                })
                .map_err(|_| None),
            Err(error) => Err(Some(error)),
        };
        draft.leaving = None;
        draft.policy = None;
        draft.review = match review {
            Ok(review) => {
                draft.problem = None;
                Some(review)
            }
            Err(error) => {
                let text = match error {
                    // Never a review that shows nothing: it is what gets approved.
                    None => "The difference could not be shown. Nothing was saved.".into(),
                    Some(error) => draft_error_text(&error),
                };
                draft.problem = Some((Level::Bad, text));
                None
            }
        };
    }

    /// The base, the approved draft and the revision it began under, to apply,
    /// once. Nothing unless a review is on screen that shows a change.
    pub fn approve(&mut self) -> Option<(Manifest, String, Revision)> {
        let shown = self.shown()?;
        let draft = shown.draft.as_mut()?;
        if let Some(Reviewing::Asking(_)) = draft.review {
            draft.held = true; // this press may still be down when the answer comes
        }
        if draft.held {
            return None;
        }
        match draft.review.take() {
            Some(Reviewing::Done {
                draft: text,
                after,
                diff: Some(diff),
                revision,
                ..
            }) => {
                draft.leaving = None;
                draft.held = true;
                draft.review = Some(Reviewing::Applying { after, diff });
                Some((shown.manifest.clone(), text, revision))
            }
            other => {
                draft.review = other;
                None
            }
        }
    }

    pub fn applied(
        &mut self,
        result: Result<Manifest, ApplyError>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(shown) = self.shown() else { return };
        let Some(draft) = shown.draft.as_mut() else {
            return;
        };
        let Some(Reviewing::Applying { after, .. }) = draft.review.take() else {
            return;
        };
        draft.leaving = None;
        let (now, how) = match result {
            Ok(now) if now.text == after.text => (now, "Applied.".to_owned()),
            Ok(now) => {
                let how = "Applied, but the server stored something else than the review showed.";
                (now, how.to_owned())
            }
            Err(ApplyError::Draft(error)) => return self.reviewed(Err(error), cx),
            Err(ApplyError::Lost { why, now }) => {
                let why = match &why {
                    // Not a refusal: the change may be stored all the same.
                    DraftError::Rejected(reason) => format!("The server answered: {reason}"),
                    why => draft_error_text(why),
                };
                match now {
                    Some(now) if now.text == after.text => (
                        now,
                        format!("Applied, though the answer was unclear ({why})."),
                    ),
                    Some(now) if now.text != shown.manifest.text => {
                        match difference(&shown.manifest.text, &now.text, cx) {
                            Ok(diff) => {
                                draft.review = Some(Reviewing::Changed {
                                    now,
                                    diff,
                                    lost: Some(why),
                                });
                            }
                            Err(_) => draft.problem = Some((Level::Warning, unknown(&why))),
                        }
                        return;
                    }
                    Some(_) => {
                        let text = format!(
                            "{why}. The change was not there when the object was read again, but \
                             may still arrive. Review reads it once more."
                        );
                        draft.problem = Some((Level::Warning, text));
                        return;
                    }
                    None => {
                        draft.problem = Some((Level::Warning, unknown(&why)));
                        return;
                    }
                }
            }
        };
        let kind = &self.object.resource;
        let pods = if kind.group.is_empty() && ["ConfigMap", "Secret"].contains(&&*kind.kind) {
            " Running Pods may need a restart to see it."
        } else {
            ""
        };
        self.loaded(Ok(now), window, cx);
        // Anything but a plain success is worth a second look.
        let level = if how == "Applied." {
            Level::Good
        } else {
            Level::Warning
        };
        let text = format!("{how} This is the object as stored.{pods}");
        self.notice = Some((level, text));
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
        self.policy = None;
        if let Some(Reviewing::Applying { .. }) = self.draft().and_then(|d| d.review.as_ref()) {
            return; // there is no way back from it
        }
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

    /// Where an apply goes.
    fn target(&self) -> String {
        if self.object.resource.namespaced {
            format!("{} / {}", self.context, self.object.namespace)
        } else {
            format!("{}, cluster-wide", self.context)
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
        if self.draft().is_none()
            && let Some(policy) = &self.policy
        {
            return Some(policy.clone());
        }
        let shown = match &self.result {
            None => return Some("Loading\u{2026}".into()),
            Some(Err(error)) => return Some(error_text(error)),
            Some(Ok(shown)) => shown,
        };
        let Some(draft) = &shown.draft else {
            return self.notice.as_ref().map(|(_, text)| text.clone());
        };
        if let Some(how) = draft.leaving {
            let key = match how {
                Leave::Back => "Esc or Discard",
                Leave::Close => "Close",
                Leave::SwitchContext => "Choosing the context",
                Leave::Reconnect => "Cmd-R",
                Leave::Quit => "Cmd-Q or close the window",
            };
            if let Some(Reviewing::Applying { .. }) = draft.review {
                return Some(format!(
                    "The change is being sent. {key} again leaves without knowing whether it was \
                     saved."
                ));
            }
            return Some(format!(
                "This draft has changes. {key} again discards them."
            ));
        }
        if draft.review.is_none() {
            if let Some(policy) = &draft.policy {
                return Some(policy.clone());
            }
            if let Some(problem) = &draft.problem {
                return Some(problem.1.clone());
            }
        }
        Some(match &draft.review {
            None if shown.manifest.masked.is_some() => {
                "Draft. Values in data must be base64. Review asks the server what it would \
                 store; nothing is saved."
                    .into()
            }
            None => "Draft. Review asks the server what it would store; nothing is saved. \
                     Comments and formatting are not kept."
                .into(),
            Some(Reviewing::Asking(_)) => "Asking the server\u{2026}".into(),
            Some(Reviewing::Done { diff: None, .. }) => {
                "Dry run: the server would change nothing.".into()
            }
            Some(Reviewing::Applying { .. }) => format!("Applying to {}\u{2026}", self.target()),
            // Warnings first: a long name must not push them out of sight.
            Some(Reviewing::Done { notes, .. }) => notes
                .iter()
                .cloned()
                .chain([format!(
                    "Dry run: this is what would change in {} {}. Nothing was saved. Apply \
                     saves it to {}.",
                    self.object.resource.kind,
                    self.object.name,
                    self.target()
                )])
                .collect::<Vec<_>>()
                .join("   "),
            Some(Reviewing::Changed {
                lost: Some(why), ..
            }) => format!(
                "{why}. It is unknown whether your change was saved: the object is now neither as \
                 before nor as reviewed. This is how it differs from before. Go on with the \
                 draft, or go back to it to change it."
            ),
            Some(Reviewing::Changed { .. }) => {
                "Someone changed this object since you began. Nothing was saved. This is what they did. If you \
                 go on with the draft, it is not merged: check that the next review keeps their \
                 change."
                    .into()
            }
        })
    }

    /// How good or bad the news of [`Self::status`] is.
    fn level(&self) -> Level {
        if self.draft().is_none() && self.policy.is_some() {
            return Level::Warning;
        }
        let shown = match &self.result {
            None => return Level::Neutral,
            Some(Err(_)) => return Level::Bad,
            Some(Ok(shown)) => shown,
        };
        let Some(draft) = &shown.draft else {
            return self
                .notice
                .as_ref()
                .map_or(Level::Neutral, |(level, _)| *level);
        };
        if draft.leaving.is_some() {
            return Level::Warning;
        }
        if draft.review.is_none() {
            if draft.policy.is_some() {
                return Level::Warning;
            }
            if let Some((level, _)) = draft.problem {
                return level;
            }
        }
        match &draft.review {
            Some(Reviewing::Changed { .. }) => Level::Warning,
            Some(Reviewing::Done {
                diff: Some(_),
                notes,
                ..
            }) if notes.is_empty() => Level::Good,
            Some(Reviewing::Done { notes, .. }) if !notes.is_empty() => Level::Warning,
            _ => Level::Neutral,
        }
    }

    /// The keys that do something now.
    pub fn keys(&self, access: &Access) -> Vec<(&'static str, &'static str)> {
        const ENTER: &str = "\u{2318}\u{21b5}";
        match self.stage() {
            Stage::View => {
                let shown = self.result.as_ref().and_then(|result| result.as_ref().ok());
                let hidden =
                    shown.and_then(|shown| shown.manifest.masked.as_ref().map(|_| !shown.revealed));
                let mut keys = Vec::new();
                if shown.is_some() && hidden != Some(true) && matches!(access, Access::Writable(_))
                {
                    keys.push(("e", "Edit"));
                }
                match hidden {
                    Some(true) => keys.push(("v", "Show values")),
                    Some(false) => keys.push(("v", "Hide values")),
                    None => {}
                }
                keys.extend([("r", "Read again"), ("esc", "Close")]);
                keys
            }
            Stage::Edit => vec![(ENTER, "Review"), ("esc", "Discard")],
            Stage::Review => {
                let next = match self.draft().and_then(|draft| draft.review.as_ref()) {
                    Some(Reviewing::Applying { .. }) => return Vec::new(),
                    Some(Reviewing::Done { diff: Some(_), .. }) => Some((ENTER, "Apply")),
                    Some(Reviewing::Changed { .. }) => Some(("n", "Go on with the draft")),
                    _ => None,
                };
                next.into_iter().chain([("esc", "Back to draft")]).collect()
            }
        }
    }

    fn difference(&self) -> Option<&Difference> {
        match self.draft()?.review.as_ref()? {
            Reviewing::Done { diff, .. } | Reviewing::Changed { diff, .. } => diff.as_ref(),
            Reviewing::Applying { diff, .. } => Some(diff),
            Reviewing::Asking(_) => None,
        }
    }

    pub fn summary(&self, cx: &App) -> YamlSummary {
        YamlSummary {
            header: self.header(),
            status: self.status(),
            level: self.level(),
            text: self
                .editor()
                .map_or_else(String::new, |editor| editor.read(cx).value().to_string()),
            stage: self.stage(),
            diff: self.difference().map(|diff| diff.patch.clone()),
        }
    }

    pub fn render(&self, cx: &mut Context<Shell>, policy: Option<AnyElement>) -> Div {
        let key = |stage: Stage, key| (self.stage() == stage).then_some(key);
        let close = icon_button(
            "yaml-close",
            IconName::X,
            "Close",
            key(Stage::View, "esc"),
            cx,
        )
        .on_click(cx.listener(once(|this, window, cx| {
            this.yaml_close(&YamlClose, window, cx);
            this.let_go(|how| how == Leave::Close); // a click holds nothing down
        })));
        let stage = self.stage();
        let step = match (stage, self.draft().and_then(|draft| draft.review.as_ref())) {
            (Stage::View, _) => self.editor().map(|_| {
                button("yaml-edit", IconName::Pencil, "Edit", Some("e"), cx).on_click(cx.listener(
                    once(|this, window, cx| this.yaml_edit(&YamlEdit, window, cx)),
                ))
            }),
            (Stage::Edit, _) => Some(
                button(
                    "yaml-review",
                    IconName::FileDiff,
                    "Review",
                    Some("\u{2318}\u{21b5}"),
                    cx,
                )
                .on_click(cx.listener(once(|this, window, cx| {
                    this.cmd_up(cx); // a click is no held key
                    this.yaml_review(&YamlReview, window, cx);
                    this.cmd_up(cx); // and holds nothing down
                }))),
            ),
            (Stage::Review, Some(Reviewing::Changed { .. })) => Some(
                button(
                    "yaml-continue",
                    IconName::Pencil,
                    "Go on with the draft",
                    Some("n"),
                    cx,
                )
                .on_click(cx.listener(once(|this, window, cx| this.continue_draft(window, cx)))),
            ),
            (Stage::Review, _) => None,
        };
        let review = self.draft().and_then(|draft| draft.review.as_ref());
        let applying = matches!(review, Some(Reviewing::Applying { .. }));
        // At the far end, away from where a double click on Review lands.
        // The status names the target: a long one would squeeze the header here.
        let apply = matches!(review, Some(Reviewing::Done { diff: Some(_), .. })).then(|| {
            main_button(
                "yaml-apply",
                "Apply to",
                self.context.clone(),
                "\u{2318}\u{21b5}",
                cx,
            )
            .on_click(cx.listener(once(|this, window, cx| {
                this.cmd_up(cx); // a click is no held key
                this.yaml_apply(&YamlApply, window, cx);
                this.cmd_up(cx);
            })))
        });
        let back = (stage != Stage::View && !applying).then(|| {
            let (icon, label) = if stage == Stage::Edit {
                (IconName::Undo2, "Discard")
            } else {
                (IconName::ArrowLeft, "Back to draft")
            };
            button("yaml-back", icon, label, Some("esc"), cx).on_click(cx.listener(once(
                |this, window, cx| {
                    this.yaml_back(&YamlBack, window, cx);
                    this.let_go(|how| how == Leave::Back);
                },
            )))
        });
        let secret = match &self.result {
            Some(Ok(shown)) if shown.draft.is_none() => {
                shown.manifest.masked.as_ref().map(|_| shown.revealed)
            }
            _ => None,
        };
        let reveal = secret.map(|revealed| {
            let (icon, label) = if revealed {
                (IconName::EyeOff, "Hide values")
            } else {
                (IconName::Eye, "Show values")
            };
            button("yaml-reveal", icon, label, Some("v"), cx)
                .on_click(cx.listener(once(|this, window, cx| this.reveal_yaml(window, cx))))
        });
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                view_head(cx)
                    .child(subject(
                        self.object.name.clone(),
                        target_text("yaml-target", rems(9.), self.header()),
                        cx,
                    ))
                    .children(policy)
                    .children(apply),
            )
            // A row of its own: `Apply` must not come up where `Review` was
            // clicked, or a double click would apply what nobody has read.
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(6.))
                    .px(px(14.))
                    .py(px(6.))
                    // Keeps its place, or a double click on it would hit what took it.
                    .children((stage == Stage::Review).then(|| {
                        button("yaml-reviewed", IconName::FileDiff, "Review", None, cx)
                            .opacity(0.4)
                            .cursor_default()
                    }))
                    .children(step)
                    .children(reveal)
                    .children(back)
                    .child(div().flex_1())
                    .child(close),
            )
            .child(
                note(
                    "yaml-status",
                    self.level(),
                    self.status().unwrap_or_else(|| {
                        "Read when opened. Not shown: status, and metadata the server sets.".into()
                    }),
                    cx,
                )
                // However long, it must not push the difference off the window.
                .max_h(relative(0.2))
                .overflow_y_scroll(),
            )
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

fn draft_error_text(error: &DraftError) -> String {
    match error {
        DraftError::Invalid { line: None, reason } => format!("Not sent: {reason}."),
        DraftError::Invalid {
            line: Some(line),
            reason,
        } => format!("Not sent. Line {line}: {reason}."),
        DraftError::Rejected(reason) => format!("The server refused it: {reason}"),
        DraftError::Read(error) => error_text(error),
        DraftError::Changed(_) => "Someone changed this object".into(),
        DraftError::ReadOnly(access) => refusal(access),
    }
}

fn unknown(why: &str) -> String {
    format!(
        "{why}. It is unknown whether your change was saved. Review reads the object again: if it \
         was, it says that someone changed it."
    )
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
