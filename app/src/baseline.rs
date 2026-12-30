//! Where the M6.0 performance baseline looks at the shell. Compiled only with the
//! feature `baseline`; see `docs/decisions/performance-baseline.md`.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{IntoElement, Styled as _, canvas};
use kybernetra::catalog::Resource;
use kybernetra::session::{ListState, Skipped, Ticket};
use kybernetra_cluster::kube::baseline::{Point, RECORDER, RunId};

#[derive(Default)]
pub struct Probe {
    catalog: Option<RunId>,
    /// The list of Pods that was asked for during a run, while the table shows it.
    list: Rc<Cell<Option<(RunId, Ticket)>>>,
    snapshots: usize,
    frames: Rc<Cell<usize>>,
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
    }

    pub(crate) fn list_changed(&mut self, ticket: Ticket, list: &ListState) {
        if let Some((run, of)) = self.list.get()
            && of == ticket
            && matches!(list, ListState::Ready(_))
        {
            self.snapshots += 1;
            RECORDER.mark(run, Point::SnapshotReady);
        }
    }

    /// Lies over the first row in view and takes no room. That a row was built
    /// proves nothing: the list also builds one only to measure it.
    pub(crate) fn over_row(&self) -> Option<impl IntoElement + use<>> {
        let measured = self.list.get()?;
        let (list, frames) = (self.list.clone(), self.frames.clone());
        let paint = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let seen = window.content_mask().bounds.intersects(&bounds);
                if seen && list.get() == Some(measured) {
                    frames.set(frames.get() + 1);
                    RECORDER.mark(measured.0, Point::FirstRender);
                }
            },
        );
        Some(paint.absolute().inset_0())
    }
}
