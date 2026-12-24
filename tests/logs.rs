use kybernetra::logs::{LogBuffer, MAX_BYTES, MAX_LINE_BYTES, MAX_LINES, clean};

#[test]
fn escape_sequences_and_controls_are_removed() {
    assert_eq!(clean("\x1b[31mERROR\x1b[0m boom"), "ERROR boom");
    assert_eq!(clean("\x1b]0;title\x07after\x1b[2K"), "after");
    assert_eq!(clean("\x1bPq data\x1b\\x"), "x");
    assert_eq!(clean("a\tb\r"), "a    b");
    assert_eq!(clean("a\u{0}b\u{8}c\u{7f}d\u{9b}e"), "abcde");
    assert_eq!(clean("\x1b[31"), "");
    assert_eq!(clean("สวัสดี 漢字"), "สวัสดี 漢字");
}

#[test]
fn a_long_line_is_cut_on_a_character_boundary_and_marked() {
    let mut buffer = LogBuffer::default();
    buffer.push(&"ก".repeat(MAX_LINE_BYTES));
    let line = buffer.line(0).unwrap();
    assert!(line.ends_with(" \u{2026} (cut)"));
    assert!(line.len() <= MAX_LINE_BYTES + " \u{2026} (cut)".len());
}

#[test]
fn the_oldest_lines_go_first_by_count() {
    let mut buffer = LogBuffer::default();
    for i in 0..MAX_LINES {
        assert_eq!(buffer.push(&i.to_string()), 0);
    }
    assert_eq!(buffer.push("new"), 1);
    assert_eq!(buffer.len(), MAX_LINES);
    assert_eq!(buffer.line(0), Some("1"));
    assert_eq!(buffer.dropped(), 1);
}

#[test]
fn the_total_size_is_bounded_too() {
    let mut buffer = LogBuffer::default();
    let line = "x".repeat(MAX_LINE_BYTES);
    for _ in 0..MAX_BYTES / MAX_LINE_BYTES + 10 {
        buffer.push(&line);
    }
    let held: usize = (0..buffer.len())
        .map(|i| buffer.line(i).unwrap().len())
        .sum();
    assert!(held <= MAX_BYTES);
    assert_eq!(buffer.dropped(), 10);
}

#[test]
fn an_escape_without_its_end_hides_nothing() {
    assert_eq!(clean("ok \x1b]0;ERROR down"), "ok 0;ERROR down");
    assert_eq!(clean("a \x1bPERROR"), "a ERROR");
    assert_eq!(clean("\x1b[31;กขค ERROR"), "กขค ERROR");
    // One that does end, after one that does not.
    assert_eq!(clean("\x1b]a\x1b[0mb\x1b]t\x07c"), "c");
    assert_eq!(clean("\x1b]a\x1b]b"), "ab");
}

/// Looking for the end again at every introducer would take minutes here.
#[test]
fn many_endless_escapes_are_cleaned_at_once() {
    let hostile = "\x1b]".repeat(128 * 1024);
    let start = std::time::Instant::now();
    assert_eq!(clean(&hostile), "");
    assert!(start.elapsed().as_secs() < 5);
}
