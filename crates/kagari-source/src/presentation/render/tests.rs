use crate::{
    diagnostic::{Diagnostic, DiagnosticKind, Severity},
    presentation::{
        Applicability, DiagnosticLabel, DiagnosticRecord, DiagnosticReport, LabelStyle, Suggestion,
        TextEdit,
    },
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_base::span::Span;
use unicode_width::UnicodeWidthStr;

fn record(source: &SourceFile, start: usize, end: usize) -> DiagnosticRecord {
    let diagnostic =
        Diagnostic::error(DiagnosticKind::UnexpectedToken).with_span(Span::new(start, end));
    DiagnosticRecord::from_diagnostic(&diagnostic, source)
}

#[test]
fn display_escapes_custom_fields_and_aligns_unicode_excerpts_and_previews() {
    let source = SourceFile::new("a\u{202e}.kgr", "界\tA\u{301}👩‍💻\x1b");
    let mut first = record(&source, 7, 11);
    first.severity = Severity::Warning;
    first.code = "W\x1b[31m\n\u{202e}".into();
    first.message = "bad\r\u{9b}".into();
    first.labels[0].message = "label\u{2067}".into();
    first.notes.push("note\u{2028}".into());
    first.helps.push("help\t\u{061c}".into());
    first.suggestions.push(
        Suggestion::new(
            "fix\u{200f}".into(),
            vec![TextEdit {
                span: source.span(Span::new(7, 18)).unwrap(),
                replacement: "x\x1b[2J\u{2066}".into(),
            }],
            Applicability::MaybeIncorrect,
        )
        .unwrap(),
    );
    let report = DiagnosticReport::capture(vec![first], |_| Some(&source));
    assert_eq!(
        report.to_string(),
        concat!(
            "warning[W\\x1b[31m\\n\\u{202e}]: bad\\r\\x9b\n",
            "  --> a\\u{202e}.kgr:1:8\n",
            " 1 | 界  A\u{301}👩‍💻\\x1b\n",
            "   |      ^^ label\\u{2067}\n",
            "  = note\\u{2028}\n",
            "  = help: help\\t\\u{61c}\n",
            "  = help: fix\\u{200f}\n",
            "    + a\\u{202e}.kgr:1:8..1:19\n",
            "    | 界  A\u{301}x\\x1b[2J\\u{2066}\\x1b\n",
            "    |      ++++++++++++++++",
        )
    );
}

#[test]
fn display_uses_only_the_captured_revision_and_preserves_producer_order() {
    let mut db = SourceDatabase::default();
    let id = db
        .set("revision.kgr", "head\nbefore".into(), SourceLayer::Base)
        .unwrap();
    let original = db.snapshot();
    let source = original.file(id).unwrap();
    let mut first = record(source, 5, 11);
    first.message = "later site".into();
    let mut second = record(source, 0, 4);
    second.message = "earlier site".into();
    let report = DiagnosticReport::capture(vec![first, second], |id| {
        original.file(id).map(AsRef::as_ref)
    });
    drop(original);
    db.set("revision.kgr", "head\nafter!".into(), SourceLayer::Overlay)
        .unwrap();
    let current = db.snapshot();
    let stale = DiagnosticReport::capture(report.records().to_vec(), |id| {
        current.file(id).map(AsRef::as_ref)
    });
    let plain = report.to_string();
    assert!(plain.find("later site").unwrap() < plain.find("earlier site").unwrap());
    assert!(
        plain.contains(" 2 | before\n   | ^^^^^^\nerror["),
        "{plain}"
    );
    assert!(plain.ends_with(" 1 | head\n   | ^^^^"));
    let unavailable = stale.to_string();
    assert_eq!(
        unavailable.matches("source location unavailable").count(),
        2
    );
    assert!(!unavailable.contains("-->"));
    assert!(!unavailable.contains("after!"));
}

#[test]
fn display_rejects_invalid_ranges_and_never_previews_part_of_a_stale_group() {
    let file = SourceFile::new("a.kgr", "界x");
    let other = SourceFile::new("other.kgr", "other");
    let mut diagnostic = record(&file, 3, 4);
    let mut invalid = diagnostic.span.unwrap();
    invalid.range.start = 1;
    diagnostic.labels.push(DiagnosticLabel {
        span: invalid,
        style: LabelStyle::Secondary,
        message: "invalid\nlabel".into(),
    });
    let mut stale = other.span(Span::new(0, 5)).unwrap();
    stale.revision.0 += 1;
    diagnostic.suggestions.push(
        Suggestion::new(
            "rename\x1b".into(),
            vec![
                TextEdit {
                    span: diagnostic.span.unwrap(),
                    replacement: "partial".into(),
                },
                TextEdit {
                    span: stale,
                    replacement: "partial".into(),
                },
            ],
            Applicability::MachineApplicable,
        )
        .unwrap(),
    );
    let report = DiagnosticReport::capture(vec![diagnostic, record(&other, 0, 5)], |id| {
        [&file, &other].into_iter().find(|file| file.id() == id)
    });
    let text = report.to_string();
    assert!(text.contains("invalid\\nlabel (location unavailable)"));
    assert!(
        text.contains("omitted suggestion `rename\\x1b` because an edit location is unavailable")
    );
    assert!(!text.contains("partial"));
    assert!(text.contains(" 1 | other"));
}

#[test]
fn display_crops_at_one_hundred_cells_and_has_no_trailing_separator() {
    let padding = "a".repeat(100);
    let file = SourceFile::new("long.kgr", format!("{padding}X{padding}"));
    let report = DiagnosticReport::capture(vec![record(&file, 100, 101)], |_| Some(&file));
    let text = report.to_string();
    let excerpt = text.lines().nth(2).unwrap();
    assert_eq!(excerpt.width(), 100);
    assert!(excerpt.starts_with(" 1 | …") && excerpt.ends_with('…'));
    let offset = excerpt.split_once('X').unwrap().0.width();
    assert_eq!(text.lines().last().unwrap().find('^'), Some(offset));
    assert!(text.ends_with('^'));
    assert_eq!(
        DiagnosticReport::capture(Vec::new(), |_| None).to_string(),
        ""
    );
}
