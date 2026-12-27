use super::render;
use crate::report::{Edit, Label, Location, Record, Suggestion, location};
use kagari_base::span::Span;
use kagari_source::{presentation::LabelStyle, source::SourceFile};
use unicode_width::UnicodeWidthStr;

fn site(source: &SourceFile, start: usize, end: usize) -> Location {
    location(source.span(Span::new(start, end)).unwrap(), source).unwrap()
}

fn secondary(location: Location, message: &str) -> Label {
    Label {
        location: Some(location),
        style: LabelStyle::Secondary,
        message: message.into(),
    }
}

fn diagnostic(primary: Location) -> Record {
    Record {
        limited: true,
        kind: "diagnostic",
        context: String::new(),
        mode: None,
        code: "E0204".into(),
        slug: None,
        severity: "error",
        message: "mismatch".into(),
        location: Some(primary),
        labels: Vec::new(),
        notes: Vec::new(),
        helps: Vec::new(),
        suggestions: Vec::new(),
    }
}

#[test]
fn byte_headers_and_cell_markers_survive_escaping_and_partial_clusters() {
    let source = SourceFile::new("a\u{202e}.kgr", "界\tA\u{301}👩‍💻\x1b!");
    let mut record = diagnostic(site(&source, 7, 11));
    record.labels = vec![
        secondary(site(&source, 5, 7), "accent"),
        secondary(site(&source, 7, 18), "whole emoji"),
        secondary(site(&source, 19, 20), "after\nescape"),
    ];
    record.context = "app\r".into();
    record.notes.push("note\u{9b}\u{2028}".into());
    record.helps.push("help\x1b[2J".into());
    let plain = render(&record, 80, false);
    assert!(
        plain.contains("(app\\r)\n  --> a\\u{202e}.kgr:1:8"),
        "{plain}"
    );
    assert!(plain.contains(
        " 1 | 界  A\u{301}👩‍💻\\x1b!\n   |      ^^\n   |     - accent\n   |      -- whole emoji\n   |            - after\\nescape"
    ), "{plain}");
    assert!(plain.ends_with("note\\x9b\\u{2028}\n  = help: help\\x1b[2J"));
    assert!(!plain.contains('\x1b'));
    let colored = render(&record, 80, true);
    assert!(colored.contains("\x1b[31m^^\x1b[0m"));
    assert!(colored.contains("\x1b[34m--\x1b[0m"));
    assert!(!colored.contains("\x1b[2J"));
}

#[test]
fn grouped_windows_keep_authored_file_identity_and_fall_back_to_locations() {
    let file = SourceFile::new("same.kgr", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj");
    let other = SourceFile::new("same.kgr", "foreign");
    let mut record = diagnostic(site(&file, 8, 9));
    record.labels = vec![
        secondary(site(&other, 0, 7), "other"),
        secondary(site(&file, 0, 1), "near"),
        secondary(site(&file, 18, 19), "far"),
        Label {
            location: None,
            style: LabelStyle::Secondary,
            message: "stale".into(),
        },
    ];
    let text = render(&record, 60, false);
    assert_eq!(text.matches("--> same.kgr:").count(), 3, "{text}");
    assert!(text.contains("--> same.kgr:5:1\n 1 | a\n   | - near\n 2 | b\n 3 | c\n 4 | d\n 5 | e"));
    assert!(text.contains("--> same.kgr:10:1\n 10 | j"));
    assert!(!text.contains("6 | f"));
    assert!(text.contains("--> same.kgr:1:1\n 1 | foreign\n   | ------- other"));
    let narrow = render(&record, 12, false);
    assert!(!narrow.contains(" | "));
    assert!(narrow.contains("same.kgr:1:1 - other"));
    assert!(narrow.contains("same.kgr:10:1 - far"));
    assert!(narrow.ends_with("stale (location unavailable)"));
}

#[test]
fn folded_multiline_ranges_keep_interior_labels_and_respect_exclusive_crlf_ends() {
    let text = "one\r\n\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\neight\r\nskip\r\n";
    let file = SourceFile::new("lines.kgr", text);
    let mut record = diagnostic(site(&file, 0, text.find("skip").unwrap()));
    let interior = text.find("four").unwrap();
    record
        .labels
        .push(secondary(site(&file, interior, interior + 4), "inside"));
    let rendered = render(&record, 80, false);
    assert!(
        rendered.contains("1 | ╭ one\n   | │ ^^^\n 2 | │ \n   | │ ^"),
        "{rendered}"
    );
    assert_eq!(rendered.matches("│ …").count(), 2);
    assert!(rendered.contains("4 | │ four\n   | │ ^^^^\n   | │ ---- inside"));
    assert!(rendered.contains("7 | │ seven"));
    assert!(rendered.contains("8 | ╰ eight"));
    assert!(!rendered.contains("skip"));
    assert!(!rendered.contains('\r'));
    let eof = diagnostic(site(&file, text.len(), text.len()));
    assert!(render(&eof, 80, false).ends_with(":10:1\n 10 | \n    | ^"));
}

#[test]
fn long_lines_keep_distant_markers_aligned_to_their_own_crops() {
    let repeated = "界👩‍💻".repeat(30);
    let text = format!("{repeated}X{repeated}Y{repeated}");
    let file = SourceFile::new("long.kgr", &text);
    let x = text.find('X').unwrap();
    let y = text.find('Y').unwrap();
    let mut record = diagnostic(site(&file, x, x + 1));
    record
        .labels
        .push(secondary(site(&file, y, y + 1), "second"));
    let rendered = render(&record, 34, false);
    let mut lines = rendered.lines().skip(2);
    for (target, symbol) in [('X', '^'), ('Y', '-')] {
        let excerpt = lines.next().unwrap();
        let marker = lines.next().unwrap();
        assert!(excerpt.starts_with(" 1 | …") && excerpt.ends_with('…'));
        assert!(excerpt.width() <= 34);
        assert!(!excerpt.replace("👩‍💻", "").contains(['👩', '💻', '\u{200d}']));
        assert_eq!(
            excerpt.split_once(target).unwrap().0.width(),
            marker.split_once(symbol).unwrap().0.width()
        );
    }
    assert!(lines.next().is_none());
}

#[test]
fn alternatives_keep_multipart_previews_and_mark_only_changed_cells() {
    let first = SourceFile::new("call.kgr", "f(x)");
    let second = SourceFile::new("other.kgr", "abc");
    let mut record = diagnostic(site(&first, 2, 3));
    record.suggestions = vec![
        Suggestion {
            message: "rename".into(),
            applicability: "maybe_incorrect",
            edits: vec![
                Edit {
                    location: site(&first, 2, 3),
                    replacement: "界".into(),
                },
                Edit {
                    location: site(&second, 1, 2),
                    replacement: String::new(),
                },
            ],
        },
        Suggestion {
            message: "insert".into(),
            applicability: "maybe_incorrect",
            edits: vec![Edit {
                location: site(&first, 2, 2),
                replacement: "\r\n\t!".into(),
            }],
        },
    ];
    let rendered = render(&record, 60, false);
    assert_eq!(rendered.matches("help:").count(), 2);
    assert!(rendered.contains("help: rename (2 edits together)"));
    assert!(rendered.contains("+ call.kgr:1:3..1:4\n    | f(界)\n    |   ++"));
    assert!(rendered.contains("- other.kgr:1:2..1:3\n    | abc\n    |  -"));
    assert!(rendered.ends_with(
        "help: insert\n    + call.kgr:1:3\n    | f(\n    |   +\n    |     !x)\n    | +++++"
    ));
    assert!(render(&record, 12, false).ends_with("call.kgr:1:3 \\r\\n\\t!"));
}
