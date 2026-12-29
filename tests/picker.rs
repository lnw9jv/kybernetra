mod common;

use std::sync::Arc;

use kybernetra::catalog::Resource;
use kybernetra::picker::{Event, Picker};

fn query(q: &str) -> Event {
    Event::Query(q.into())
}

fn highlighted_group(picker: &Picker) -> Option<&str> {
    picker.highlighted().map(|r: &Resource| r.group.as_str())
}

#[test]
fn opening_highlights_first_suggestion() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let picker = Picker::open(items.clone());
    assert!(picker.is_open());
    assert_eq!(picker.highlighted().unwrap().plural, "configmaps");
}

#[test]
fn arrows_preview_and_escape_cancels_without_navigating() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let before = nav.clone();
    let mut picker = Picker::open(items.clone());

    picker.handle(query("wd"), &mut nav);
    assert_eq!(highlighted_group(&picker), Some("a.example"));
    picker.handle(Event::Down, &mut nav);
    assert_eq!(highlighted_group(&picker), Some("b.example"));
    assert_eq!(nav, before);
    picker.handle(Event::Up, &mut nav);
    assert_eq!(highlighted_group(&picker), Some("a.example"));
    picker.handle(Event::Escape, &mut nav);

    assert!(!picker.is_open());
    assert_eq!(nav, before);
}

#[test]
fn arrows_clamp_at_both_ends() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let mut picker = Picker::open(items.clone());

    picker.handle(query("wd"), &mut nav);
    picker.handle(Event::Up, &mut nav);
    assert_eq!(highlighted_group(&picker), Some("a.example"));
    picker.handle(Event::Down, &mut nav);
    picker.handle(Event::Down, &mut nav);
    assert_eq!(highlighted_group(&picker), Some("b.example"));
}

#[test]
fn enter_on_empty_result_does_not_commit_previous_highlight() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let before = nav.clone();
    let mut picker = Picker::open(items.clone());

    picker.handle(query("cm"), &mut nav);
    picker.handle(query("unknown"), &mut nav);
    assert!(picker.highlighted().is_none());
    picker.handle(Event::Enter, &mut nav);

    assert!(picker.is_open());
    assert_eq!(nav, before);
}

#[test]
fn enter_opens_configmaps_in_same_namespace() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let mut picker = Picker::open(items.clone());

    picker.handle(query("cm"), &mut nav);
    picker.handle(Event::Enter, &mut nav);

    assert!(!picker.is_open());
    assert_eq!(nav.selected.plural, "configmaps");
    assert_eq!(nav.context, "staging");
    assert_eq!(nav.request_namespaces(), [Some("payments")]);
}

#[test]
fn click_selects_that_row() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let mut picker = Picker::open(items.clone());

    picker.handle(query("wd"), &mut nav);
    picker.handle(Event::Click(1), &mut nav);

    assert!(!picker.is_open());
    assert_eq!(nav.selected.plural, "widgets");
    assert_eq!(nav.selected.group, "b.example");
}

#[test]
fn click_outside_results_is_ignored() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let before = nav.clone();
    let mut picker = Picker::open(items.clone());

    picker.handle(query("wd"), &mut nav);
    picker.handle(Event::Click(99), &mut nav);

    assert!(picker.is_open());
    assert_eq!(nav, before);
}

#[test]
fn events_after_close_are_ignored() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let before = nav.clone();
    let mut picker = Picker::open(items.clone());

    picker.handle(Event::Escape, &mut nav);
    picker.handle(query("cm"), &mut nav);
    picker.handle(Event::Enter, &mut nav);
    picker.handle(Event::Click(0), &mut nav);

    assert!(!picker.is_open());
    assert_eq!(nav, before);
}

#[test]
fn matches_and_highlight_index_follow_query() {
    let items: Arc<[Resource]> = common::fixtures().into();
    let mut nav = common::staging_payments();
    let mut picker = Picker::open(items.clone());

    picker.handle(query("wd"), &mut nav);
    let rows: Vec<_> = picker.matches().iter().map(|r| r.group.as_str()).collect();
    assert_eq!(rows, vec!["a.example", "b.example"]);
    assert_eq!(picker.highlighted_index(), Some(0));
    picker.handle(Event::Down, &mut nav);
    assert_eq!(picker.highlighted_index(), Some(1));
    picker.handle(query("unknown"), &mut nav);
    assert!(picker.matches().is_empty());
    assert_eq!(picker.highlighted_index(), None);
}
