//! Where the M6.0 performance baseline looks at the shell. Compiled only with the
//! feature `baseline`; see `docs/decisions/performance-baseline.md`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::{IntoElement, Styled as _, canvas};
use kybernetra::catalog::Resource;
use kybernetra::session::{ListState, Skipped, Ticket};
use kybernetra_cluster::kube::baseline::{Point, RECORDER, RunId};

#[derive(Default)]
pub struct Probe {
    catalog: Option<RunId>,
    /// The list of Pods that was asked for during a run, while the table shows it.
    list: Rc<Cell<Option<(RunId, Ticket)>>>,
    /// The list has come whole, so that the rows painted are its own and not those
    /// of before.
    whole: Rc<Cell<bool>>,
    /// The status of the first row in the frame that marked `FirstRender`.
    status: Rc<RefCell<Option<Option<String>>>>,
    snapshots: usize,
    frames: Rc<Cell<usize>>,
    /// Goes up with every other text in the search field.
    asked: u64,
    /// The last of them whose table was painted, and when it first was.
    painted: Rc<Cell<Option<(u64, Instant)>>>,
}

impl Probe {
    /// Complete lists the table took from the measured watch.
    pub fn snapshots(&self) -> usize {
        self.snapshots
    }

    /// Frames in which a row of the measured list was painted.
    pub fn frames(&self) -> usize {
        self.frames.get()
    }

    pub fn asked(&self) -> u64 {
        self.asked
    }

    /// When the table was first painted with the text that `asked` counts. `None`
    /// when it was not yet, or never, as another text came first.
    pub fn painted(&self, asked: u64) -> Option<Instant> {
        let painted = self.painted.get().filter(|(of, _)| *of == asked);
        painted.map(|(_, at)| at)
    }

    pub fn painted_status(&self) -> Option<String> {
        self.status.borrow().clone().flatten()
    }

    pub(crate) fn asks(&mut self) {
        self.asked += 1;
    }

    /// The last child of the table, so that it is painted after the rows, or after
    /// the words that there are none.
    pub(crate) fn over_table(&self) -> impl IntoElement + use<> {
        let (asked, painted) = (self.asked, self.painted.clone());
        let paint = canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                if painted.get().is_none_or(|(of, _)| of != asked) {
                    painted.set(Some((asked, Instant::now())));
                }
            },
        );
        paint.absolute().inset_0()
    }

    pub(crate) fn connects(&mut self) {
        self.catalog = RECORDER.current();
        self.list.set(None);
    }

    /// The kinds are installed, and no list was asked for yet.
    pub(crate) fn catalog_installed(&mut self, skipped: Skipped) {
        if let Some(run) = self.catalog.take().filter(|_| skipped.is_empty()) {
            RECORDER.mark(run, Point::Catalog);
        }
    }

    pub(crate) fn list_starts(&mut self, ticket: Ticket, kind: &Resource) {
        let pods = kind.group.is_empty() && kind.plural == "pods";
        let run = RECORDER.current().filter(|_| pods);
        self.list.set(run.map(|run| (run, ticket)));
        self.whole.set(false);
        *self.status.borrow_mut() = None;
    }

    pub(crate) fn list_changed(&mut self, ticket: Ticket, list: &ListState) {
        if let Some((run, of)) = self.list.get()
            && of == ticket
            && matches!(list, ListState::Ready(_))
        {
            self.snapshots += 1;
            self.whole.set(true);
            RECORDER.mark(run, Point::SnapshotReady);
        }
    }

    /// Lies over the first row in view and takes no room. That a row was built
    /// proves nothing: the list also builds one only to measure it.
    pub(crate) fn over_row(&self, status: Option<String>) -> Option<impl IntoElement + use<>> {
        let measured = self.list.get()?;
        let (list, frames) = (self.list.clone(), self.frames.clone());
        let (whole, painted) = (self.whole.clone(), self.status.clone());
        let paint = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let seen = window.content_mask().bounds.intersects(&bounds);
                if seen && list.get() == Some(measured) {
                    frames.set(frames.get() + 1);
                    if whole.get() {
                        painted.borrow_mut().get_or_insert(status);
                        RECORDER.mark(measured.0, Point::FirstRender);
                    }
                }
            },
        );
        Some(paint.absolute().inset_0())
    }
}
