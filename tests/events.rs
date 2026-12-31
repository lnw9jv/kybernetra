//! Which Events of an object are kept, and in what order.

use kybernetra::events::{Events, ObjectEvent, SHOWN};

fn event(name: &str, last: Option<i64>) -> ObjectEvent {
    ObjectEvent {
        name: name.into(),
        kind: "Normal".into(),
        reason: "Started".into(),
        message: "sentinel-secret-value".into(),
        source: "kubelet".into(),
        container: None,
        first: last,
        last,
        count: 1,
    }
}

fn read(pages: Vec<Vec<ObjectEvent>>) -> Events {
    let mut events = Events::default();
    for page in pages {
        events.add(page);
    }
    events
}

fn names(events: &Events) -> Vec<&str> {
    events.newest.iter().map(|e| e.name.as_str()).collect()
}

/// One Event at each of `times`.
fn at(times: std::ops::Range<i64>) -> Vec<ObjectEvent> {
    times.map(|t| event(&format!("e.{t}"), Some(t))).collect()
}

#[test]
fn time_decides_before_the_name() {
    let (late, early) = (
        event("pod.aaa", Some(900_000)),
        event("pod.zzz", Some(100_000)),
    );
    for page in [vec![late.clone(), early.clone()], vec![early, late]] {
        assert_eq!(names(&read(vec![page])), ["pod.aaa", "pod.zzz"]);
    }
}

#[test]
fn the_name_decides_only_between_equal_times() {
    let events = read(vec![vec![
        event("a.1", Some(100)),
        event("a.3", Some(200)),
        event("a.2", Some(200)),
        event("a.4", None),
    ]]);
    assert_eq!(names(&events), ["a.3", "a.2", "a.1", "a.4"]);
}

#[test]
fn only_the_newest_fifty_are_kept_across_pages() {
    for pages in [vec![at(0..53)], vec![at(0..20), at(20..40), at(40..53)]] {
        let events = read(pages);
        assert_eq!(events.newest.len(), SHOWN);
        assert_eq!(events.newest[0].last, Some(52));
        assert_eq!(events.newest[49].last, Some(3));
        assert_eq!(events.older, 3);
    }
    let events = read(vec![at(0..50)]);
    assert_eq!((events.newest.len(), events.older), (50, 0));
}

#[test]
fn the_count_of_older_events_adds_up() {
    let mut events = Events::default();
    for (page, older) in [(at(0..60), 10), (at(60..120), 70), (at(120..130), 80)] {
        events.add(page);
        assert_eq!((events.newest.len(), events.older), (50, older));
    }
}

#[test]
fn debug_does_not_show_the_message() {
    let events = read(vec![at(0..1)]);
    let text = format!("{events:?}");
    assert!(text.contains("Started"), "{text}");
    assert!(!text.contains("sentinel"), "{text}");
}
