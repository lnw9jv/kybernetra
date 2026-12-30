//! Timing marks for the M6.0 performance baseline. Compiled only with the feature
//! `baseline`, which no ordinary build has. See `docs/decisions/performance-baseline.md`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use ::kube::Resource;
use ::kube::runtime::watcher::{Error, Event};

/// What a sample waits for, in the order it has to come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    /// The first Pod was decoded, and with it the first page.
    FirstResponse,
    /// The last Pod was, before the rows are copied and sorted.
    CompleteList,
    SnapshotReady,
    /// The first visible row of that snapshot was painted.
    FirstRender,
    /// The kinds can be picked.
    Catalog,
}

/// One measurement. A late event of an earlier one marks nothing in the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunId(u64);

struct Run {
    id: RunId,
    start: Instant,
    marks: [Option<Duration>; 5],
    /// A list has begun; a second one would mix two into one time.
    listing: bool,
    void: bool,
}

pub struct Recorder {
    run: Mutex<(u64, Option<Run>)>,
}

/// The one of this process: it measures one watch or one discovery at a time.
pub static RECORDER: Recorder = Recorder::new();

impl Recorder {
    pub const fn new() -> Self {
        Self {
            run: Mutex::new((0, None)),
        }
    }

    /// Starts the clock, and forgets a run that was not finished.
    pub fn begin(&self) -> RunId {
        let mut run = self.run.lock().expect("recorder");
        run.0 += 1;
        let id = RunId(run.0);
        run.1 = Some(Run {
            id,
            start: Instant::now(),
            marks: [None; 5],
            listing: false,
            void: false,
        });
        id
    }

    /// For what starts now to keep. Never ask when an event arrives: by then
    /// another run may have begun.
    pub fn current(&self) -> Option<RunId> {
        let run = self.run.lock().expect("recorder");
        run.1.as_ref().map(|run| run.id)
    }

    /// The first mark of a point counts.
    pub fn mark(&self, run: RunId, point: Point) {
        let now = Instant::now(); // before waiting for the lock
        self.with(run, |run| {
            run.marks[point as usize].get_or_insert(now - run.start);
        });
    }

    fn list_begins(&self, run: RunId) {
        self.with(run, |run| {
            run.void |= run.listing;
            run.listing = true;
        });
    }

    fn with(&self, id: RunId, change: impl FnOnce(&mut Run)) {
        let mut run = self.run.lock().expect("recorder");
        if let Some(run) = run.1.as_mut().filter(|run| run.id == id) {
            change(run);
        }
    }

    pub fn has(&self, run: RunId, point: Point) -> bool {
        let mut has = false;
        self.with(run, |run| has = run.marks[point as usize].is_some());
        has
    }

    /// Ends the run. The times of `points` since its start, or why they are void.
    pub fn finish(&self, run: RunId, points: &[Point]) -> Result<Vec<Duration>, String> {
        let mut state = self.run.lock().expect("recorder");
        let done = state.1.take_if(|active| active.id == run);
        let done = done.ok_or("another run has begun")?;
        if done.void {
            return Err("the list started over".into());
        }
        let times = points
            .iter()
            .map(|point| done.marks[*point as usize].ok_or(format!("no mark for {point:?}")))
            .collect::<Result<Vec<_>, _>>()?;
        if !times.is_sorted() {
            return Err("the marks are out of order".into());
        }
        Ok(times)
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

/// Marks the list of a Pod watch that is made during a run, and nothing else.
pub(super) fn list_marks<K: Resource<DynamicType = ()>>(
    recorder: &'static Recorder,
) -> impl Fn() -> ListMarks + Send + Sync + 'static {
    let run = recorder.current().filter(|_| K::kind(&()) == "Pod");
    move || ListMarks {
        recorder,
        run,
        first: true,
    }
}

pub(super) struct ListMarks {
    recorder: &'static Recorder,
    run: Option<RunId>,
    first: bool,
}

impl ListMarks {
    pub fn see<K>(&mut self, event: &Result<Event<K>, Error>) {
        let Some(run) = self.run else {
            return;
        };
        match event {
            Ok(Event::Init) => self.recorder.list_begins(run),
            // Not once for each of the 10,000 rows.
            Ok(Event::InitApply(_)) if self.first => {
                self.first = false;
                self.recorder.mark(run, Point::FirstResponse);
            }
            Ok(Event::InitDone) => self.recorder.mark(run, Point::CompleteList),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use k8s_openapi::api::apps::v1::Deployment;
    use k8s_openapi::api::core::v1::Pod;

    use super::Point::*;
    use super::*;

    const LIST: [Point; 3] = [FirstResponse, CompleteList, SnapshotReady];

    /// Its own, so that tests do not end each other's run.
    fn recorder() -> &'static Recorder {
        Box::leak(Box::new(Recorder::new()))
    }

    fn see(marks: &mut ListMarks, events: Vec<Event<Pod>>) {
        for event in events {
            marks.see(&Ok(event));
        }
    }

    fn page() -> Vec<Event<Pod>> {
        vec![
            Event::InitApply(Pod::default()),
            Event::InitApply(Pod::default()),
        ]
    }

    #[test]
    fn baseline_marks_a_list_in_order_and_once() {
        let recorder = recorder();
        let run = recorder.begin();
        let mut marks = list_marks::<Pod>(recorder)();
        see(&mut marks, vec![Event::Init]);
        assert!(!recorder.has(run, FirstResponse), "nothing has arrived");
        see(&mut marks, page());
        assert!(recorder.has(run, FirstResponse) && !recorder.has(run, CompleteList));
        see(&mut marks, vec![Event::InitDone]);
        recorder.mark(run, SnapshotReady);
        std::thread::sleep(Duration::from_millis(20));
        let late = Instant::now();
        recorder.mark(run, SnapshotReady); // of a later change
        let times = recorder.finish(run, &LIST).unwrap();
        assert!(times.is_sorted() && times[2] < Duration::from_millis(20) + late.elapsed());
        assert!(recorder.finish(run, &LIST).is_err(), "only once");
    }

    #[test]
    fn baseline_marks_reject_an_incomplete_run() {
        let recorder = recorder();
        // An empty list completes without a first response.
        let run = recorder.begin();
        let mut marks = list_marks::<Pod>(recorder)();
        see(&mut marks, vec![Event::Init, Event::InitDone]);
        recorder.mark(run, SnapshotReady);
        let failed = recorder.finish(run, &LIST);
        assert_eq!(failed, Err("no mark for FirstResponse".into()));
        // One that ends early never completes.
        let run = recorder.begin();
        let mut marks = list_marks::<Pod>(recorder)();
        see(&mut marks, [vec![Event::Init], page()].concat());
        let failed = recorder.finish(run, &LIST);
        assert_eq!(failed, Err("no mark for CompleteList".into()));
        // Out of order: a mark was set in the wrong place.
        let run = recorder.begin();
        recorder.mark(run, CompleteList);
        std::thread::sleep(Duration::from_millis(1));
        recorder.mark(run, FirstResponse);
        assert!(recorder.finish(run, &LIST[..2]).is_err());
    }

    #[test]
    fn baseline_marks_reject_a_list_that_started_over() {
        let recorder = recorder();
        let run = recorder.begin();
        let start = list_marks::<Pod>(recorder);
        see(&mut start(), [vec![Event::Init], page()].concat());
        see(&mut start(), [vec![Event::Init], page()].concat());
        recorder.mark(run, CompleteList);
        recorder.mark(run, SnapshotReady);
        let failed = recorder.finish(run, &LIST);
        assert_eq!(failed, Err("the list started over".into()));
    }

    #[test]
    fn baseline_marks_ignore_an_old_watch_and_other_kinds() {
        let recorder = recorder();
        let mut unmeasured = list_marks::<Pod>(recorder)();
        let old = recorder.begin();
        let mut late = list_marks::<Pod>(recorder)();
        let run = recorder.begin();
        let mut other = list_marks::<Deployment>(recorder)();
        for marks in [&mut unmeasured, &mut late, &mut other] {
            see(marks, [vec![Event::Init], page()].concat());
        }
        recorder.mark(old, SnapshotReady);
        assert!(!recorder.has(run, FirstResponse) && !recorder.has(run, SnapshotReady));
        assert!(recorder.finish(old, &LIST).is_err());
        assert_eq!(recorder.current(), Some(run), "and it goes on");
    }
}
