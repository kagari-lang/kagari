use std::slice;

use kagari_base::span::Span;
use kagari_source::{
    diagnostic::Severity,
    identity::{FileId, FileSpan, Revision},
    presentation::{
        Applicability, DiagnosticLabel, DiagnosticRecord, LabelStyle, Suggestion, TextEdit,
    },
    source::SourceFile,
};
use serde_json::{Value, json};

use crate::tests::{
    common,
    diagnostics::{project_records, read_expectations},
};

const EXPECTED: &str = r#"[
  {"code":"ONE","severity":"error","primary":{"path":"test.kg","start":0,"end":2},
   "message":"first","labels":[
     {"span":{"path":"test.kg","start":0,"end":2},"style":"primary","message":"left"},
     {"span":{"path":"other.kg","start":0,"end":1},"style":"secondary","message":"right"}],
   "notes":["first note","second note"],"helps":["first help","second help"],
   "suggestions":[
     {"message":"rename both","applicability":"machine_applicable","edits":[
       {"span":{"path":"other.kg","start":0,"end":1},"replacement":"z"},
       {"span":{"path":"test.kg","start":0,"end":2},"replacement":"z"}]},
     {"message":"remove","applicability":"maybe_incorrect","edits":[
       {"span":{"path":"test.kg","start":0,"end":2},"replacement":""}]}]},
  {"code":"TWO","severity":"warning","primary":null,"message":"second",
   "labels":[],"notes":[],"helps":[],"suggestions":[]}
]"#;

#[test]
fn schema_requires_exact_fields_and_types_without_defaults() {
    let source = common::source("π\r\nx");
    let other = SourceFile::new("other.kg", "y");
    let sources = [&source, &other];
    let valid: Value = serde_json::from_str(EXPECTED).unwrap();
    assert!(read_expectations(EXPECTED, &sources).is_ok());
    assert!(read_expectations("[]", &sources).unwrap().is_empty());
    for field in [
        "code",
        "severity",
        "primary",
        "message",
        "labels",
        "notes",
        "helps",
        "suggestions",
    ] {
        let mut missing = valid.clone();
        missing[0].as_object_mut().unwrap().remove(field);
        assert!(
            read_expectations(&missing.to_string(), &sources).is_err(),
            "missing {field}"
        );
        for wrong in [Value::Null, json!(42), json!({})] {
            if field == "primary" && wrong.is_null() {
                continue;
            }
            let mut invalid = valid.clone();
            invalid[0][field] = wrong;
            assert!(
                read_expectations(&invalid.to_string(), &sources).is_err(),
                "wrong {field}"
            );
        }
    }
    for (path, field) in [
        ("/0/primary", "path"),
        ("/0/labels/0", "message"),
        ("/0/labels/0", "style"),
        ("/0/labels/0/span", "end"),
        ("/0/suggestions/0", "message"),
        ("/0/suggestions/0", "applicability"),
        ("/0/suggestions/0", "edits"),
        ("/0/suggestions/0/edits/0", "span"),
        ("/0/suggestions/0/edits/0", "replacement"),
    ] {
        let mut incomplete = valid.clone();
        let object = incomplete
            .pointer_mut(path)
            .unwrap()
            .as_object_mut()
            .unwrap();
        object.remove(field).unwrap();
        assert!(
            read_expectations(&incomplete.to_string(), &sources).is_err(),
            "{path}/{field}"
        );
    }
    for text in [
        "[",
        "{}",
        "null",
        "[null]",
        "[] trailing",
        r#"[["ONE","error",null,"first",[],[],[],[]]]"#,
    ] {
        assert!(read_expectations(text, &sources).is_err(), "{text}");
    }
    // Parse raw JSON, not Value: Value would silently discard duplicate keys.
    for (field, replacement) in [
        ("\"code\":\"ONE\"", "\"code\":\"ONE\",\"code\":\"ONE\""),
        ("\"code\":\"ONE\"", "\"extra\":0,\"code\":\"ONE\""),
        ("\"start\":0", "\"start\":0,\"start\":0"),
        ("\"path\":\"test.kg\"", "\"extra\":0,\"path\":\"test.kg\""),
        (
            "\"message\":\"left\"",
            "\"message\":\"left\",\"message\":\"left\"",
        ),
        ("\"message\":\"left\"", "\"extra\":0,\"message\":\"left\""),
        (
            r#""style":"primary""#,
            r#""style":"primary","style":"primary""#,
        ),
        (r#""edits":["#, r#""edits":[],"edits":["#),
        (r#""edits":["#, r#""extra":0,"edits":["#),
        (
            r#""replacement":"z""#,
            r#""replacement":"z","replacement":"z""#,
        ),
        (r#""replacement":"z""#, r#""extra":0,"replacement":"z""#),
    ] {
        let invalid = EXPECTED.replace(field, replacement);
        assert_ne!(invalid, EXPECTED, "probe must change its input");
        assert!(
            read_expectations(&invalid, &sources).is_err(),
            "{replacement}"
        );
    }
}

#[test]
fn schema_validates_all_locations_and_ordered_element_types() {
    let source = common::source("π\r\nx");
    let other = SourceFile::new("other.kg", "y");
    let sources = [&source, &other];
    let valid: Value = serde_json::from_str(EXPECTED).unwrap();
    for span in [
        json!(null),
        json!({"path":"test.kg","start":2,"end":0}),
        json!({"path":"test.kg","start":0,"end":6}),
        json!({"path":"test.kg","start":1,"end":2}),
        json!({"path":"test.kg","start":0,"end":1}),
        json!({"path":"wrong.kg","start":0,"end":2}),
        json!({"path":"test.kg","start":-1,"end":2}),
        json!({"path":"test.kg","start":0.0,"end":2}),
        json!({"path":"test.kg","start":"0","end":2}),
        json!({"path":null,"start":0,"end":2}),
        json!(["test.kg", 0, 2]),
    ] {
        let mut invalid = valid.clone();
        invalid[0]["labels"][1]["span"] = span.clone();
        assert!(
            read_expectations(&invalid.to_string(), &sources).is_err(),
            "label {span}"
        );
        invalid = valid.clone();
        invalid[0]["suggestions"][0]["edits"][1]["span"] = span.clone();
        assert!(
            read_expectations(&invalid.to_string(), &sources).is_err(),
            "edit {span}"
        );
        invalid = valid.clone();
        if !span.is_null() {
            // An independent primary range must be checked even without a label.
            invalid[0]["labels"] = json!([]);
        }
        invalid[0]["primary"] = span;
        assert!(
            read_expectations(&invalid.to_string(), &sources).is_err(),
            "invalid primary or primary label without a span"
        );
    }
    for (field, value) in [
        ("severity", json!("info")),
        ("severity", json!({"error": null})),
        (
            "labels",
            json!([[{"path":"test.kg","start":0,"end":2}, "primary", "left"]]),
        ),
        ("labels", json!([null])),
        ("notes", json!([null])),
        ("notes", json!([42])),
        ("helps", json!([null])),
        ("suggestions", json!([null])),
        (
            "suggestions",
            json!([["rename", "machine_applicable", [{"span":{"path":"test.kg","start":0,"end":2},"replacement":"z"}]]]),
        ),
    ] {
        let mut invalid = valid.clone();
        invalid[0][field] = value;
        assert!(
            read_expectations(&invalid.to_string(), &sources).is_err(),
            "{field}"
        );
    }
    for (path, value) in [
        (
            "/0/labels/0/span",
            json!({"path":"other.kg","start":0,"end":1}),
        ),
        ("/0/labels/1/style", json!("unknown")),
        ("/0/labels/1/style", json!({"secondary":null})),
        ("/0/labels/1/style", json!("primary")),
        ("/0/suggestions/0/applicability", json!("automatic")),
        (
            "/0/suggestions/0/applicability",
            json!({"machine_applicable":null}),
        ),
        ("/0/suggestions/0/edits", json!([])),
        (
            "/0/suggestions/0/edits/0",
            json!([{"path":"test.kg","start":0,"end":2},"z"]),
        ),
        ("/0/suggestions/0/edits/0/replacement", json!(false)),
    ] {
        let mut invalid = valid.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(
            read_expectations(&invalid.to_string(), &sources).is_err(),
            "{path}"
        );
    }
}

#[test]
fn projection_rejects_uncaptured_stale_and_invalid_primary_label_and_edit_spans() {
    let source = common::source("π\r\nx");
    let span = source.span(Span::new(0, 2)).unwrap();
    let record = DiagnosticRecord {
        code: "ONE".into(),
        slug: None,
        truncated: false,
        severity: Severity::Error,
        span: Some(span),
        message: "first".into(),
        labels: vec![],
        notes: vec![],
        helps: vec![],
        suggestions: vec![],
    };
    let mut wrong_file = span;
    wrong_file.file = FileId::fresh();
    let mut stale = span;
    stale.revision = Revision(1);
    let invalid = [
        wrong_file,
        stale,
        FileSpan {
            range: Span::new(1, 2),
            ..span
        },
        FileSpan {
            range: Span::new(0, 6),
            ..span
        },
        FileSpan {
            range: Span::new(2, 0),
            ..span
        },
    ];
    for span in invalid {
        let mut primary = record.clone();
        primary.span = Some(span);
        assert!(project_records(&[primary], &[&source]).is_err());
        let mut label = record.clone();
        label.labels.push(DiagnosticLabel {
            span,
            style: LabelStyle::Secondary,
            message: "bad".into(),
        });
        assert!(project_records(&[label], &[&source]).is_err());
        // Suggestion construction already rejects reversed ranges.
        if span.range.start <= span.range.end {
            let mut edit = record.clone();
            edit.suggestions.push(
                Suggestion::new(
                    "bad".into(),
                    vec![TextEdit {
                        span,
                        replacement: String::new(),
                    }],
                    Applicability::Unspecified,
                )
                .unwrap(),
            );
            assert!(project_records(&[edit], &[&source]).is_err());
        }
    }
    let same_name_wrong_file = common::source(source.text());
    assert!(project_records(slice::from_ref(&record), &[&same_name_wrong_file]).is_err());
    assert!(project_records(&[record], &[&source, &same_name_wrong_file]).is_err());
    let other = SourceFile::new("other.kg", "y");
    assert!(read_expectations(EXPECTED, &[&source, &same_name_wrong_file, &other]).is_err());
}

#[test]
fn comparison_detects_every_field_count_and_order_without_normalization() {
    let source = common::source("π\r\nx");
    let other = SourceFile::new("other.kg", "y");
    let sources = [&source, &other];
    let left = source.span(Span::new(0, 2)).unwrap();
    let right = other.span(Span::new(0, 1)).unwrap();
    let records = vec![
        DiagnosticRecord {
            code: "ONE".into(),
            slug: None,
            truncated: false,
            severity: Severity::Error,
            span: Some(left),
            message: "first".into(),
            labels: vec![
                DiagnosticLabel {
                    span: left,
                    style: LabelStyle::Primary,
                    message: "left".into(),
                },
                DiagnosticLabel {
                    span: right,
                    style: LabelStyle::Secondary,
                    message: "right".into(),
                },
            ],
            notes: vec!["first note".into(), "second note".into()],
            helps: vec!["first help".into(), "second help".into()],
            suggestions: vec![
                Suggestion::new(
                    "rename both".into(),
                    vec![
                        TextEdit {
                            span: right,
                            replacement: "z".into(),
                        },
                        TextEdit {
                            span: left,
                            replacement: "z".into(),
                        },
                    ],
                    Applicability::MachineApplicable,
                )
                .unwrap(),
                Suggestion::new(
                    "remove".into(),
                    vec![TextEdit {
                        span: left,
                        replacement: String::new(),
                    }],
                    Applicability::MaybeIncorrect,
                )
                .unwrap(),
            ],
        },
        DiagnosticRecord {
            code: "TWO".into(),
            slug: None,
            truncated: false,
            severity: Severity::Warning,
            span: None,
            message: "second".into(),
            labels: vec![],
            notes: vec![],
            helps: vec![],
            suggestions: vec![],
        },
    ];
    let expected = read_expectations(EXPECTED, &sources).unwrap();
    assert_eq!(project_records(&records, &sources).unwrap(), expected);
    let changes: &[fn(&mut Vec<DiagnosticRecord>)] = &[
        |r| r[0].code.push('!'),
        |r| r[0].severity = Severity::Warning,
        |r| r[0].message.push(' '),
        |r| r[0].span = None,
        |r| r[0].span.as_mut().unwrap().range.end = 4,
        |r| r[0].span = Some(r[0].labels[1].span),
        |r| r[0].labels[0].span.range.end = 4,
        |r| r[0].labels[0].span = r[0].labels[1].span,
        |r| r[0].labels[0].message.push('!'),
        |r| r[0].labels[0].style = LabelStyle::Secondary,
        |r| r[0].labels.swap(0, 1),
        |r| {
            r[0].labels.pop();
        },
        |r| {
            let label = r[0].labels[0].clone();
            r[0].labels.push(label);
        },
        |r| r[0].notes.swap(0, 1),
        |r| r[0].notes[0].push('!'),
        |r| {
            r[0].notes.pop();
        },
        |r| r[0].notes.push("extra".into()),
        |r| r[0].helps.swap(0, 1),
        |r| r[0].helps[0].push('!'),
        |r| r[0].helps.clear(),
        |r| r[0].suggestions.swap(0, 1),
        |r| r[0].suggestions.clear(),
        |r| r[0].suggestions[0].message.push('!'),
        |r| r[0].suggestions[0].applicability = Applicability::HasPlaceholders,
        |r| change_edits(&mut r[0].suggestions[0], |edits| edits.swap(0, 1)),
        |r| change_edits(&mut r[0].suggestions[0], |edits| edits.truncate(1)),
        |r| {
            change_edits(&mut r[0].suggestions[0], |edits| {
                edits[0].replacement.push('!')
            })
        },
        |r| {
            change_edits(&mut r[0].suggestions[0], |edits| {
                edits[1].span.range.end = 4
            })
        },
        |r| r.swap(0, 1),
        |r| {
            r.pop();
        },
        |r| r.push(r[0].clone()),
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut changed = records.clone();
        change(&mut changed);
        assert_ne!(
            project_records(&changed, &sources).unwrap(),
            expected,
            "mutation {index}"
        );
    }
}

fn change_edits(suggestion: &mut Suggestion, change: impl FnOnce(&mut Vec<TextEdit>)) {
    let mut edits = suggestion.edits().to_vec();
    change(&mut edits);
    *suggestion =
        Suggestion::new(suggestion.message.clone(), edits, suggestion.applicability).unwrap();
}
