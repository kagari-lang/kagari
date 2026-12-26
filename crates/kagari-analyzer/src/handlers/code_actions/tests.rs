//! Suggestions not yet emitted by a language rule, exercised at the LSP boundary.

use super::*;
use crate::{handlers::lifecycle::ClientFeatures, state::text::OpenDocument};
use kagari_source::{
    diagnostic::Severity,
    identity::FileSpan,
    presentation::{
        Applicability, DiagnosticLabel, DiagnosticRecord, LabelStyle, Suggestion,
        TextEdit as SourceEdit,
    },
    source_database::SourceSnapshot,
};
use lsp_types::{DocumentChanges, OneOf, Position, TextEdit};
use std::sync::Arc;

struct Example {
    input: Arc<SourceFile>,
    primary: FileSpan,
    secondary: FileSpan,
    workspace: WorkspaceInputs,
}

impl Example {
    fn new() -> Self {
        let input = Arc::new(SourceFile::new("untitled:caller", "🧵x"));
        let other = Arc::new(SourceFile::new("untitled:callee", "α\r\n界y"));
        let physical = SourceSnapshot::single_file(input.clone())
            .include_files([other.clone()], &CancellationToken::default())
            .unwrap();
        Self {
            primary: input.span(Span::new(4, 5)).unwrap(),
            secondary: other.span(Span::new(7, 8)).unwrap(),
            workspace: WorkspaceInputs {
                views: Vec::new(),
                physical,
                graphs: Vec::new(),
                open: [(&input, 3), (&other, 9)]
                    .map(|(file, version)| {
                        (
                            file.id(),
                            OpenDocument {
                                uri: file.name().parse().unwrap(),
                                version,
                                epoch: 1,
                            },
                        )
                    })
                    .into(),
                touched: Default::default(),
            },
            input,
        }
    }

    fn candidates(&self, suggestions: Vec<Suggestion>) -> Vec<Candidate> {
        Candidate::suggestions(
            DiagnosticRecord {
                severity: Severity::Error,
                code: "E0204".into(),
                slug: None,
                truncated: false,
                span: Some(self.primary),
                message: "argument type mismatch".into(),
                labels: vec![DiagnosticLabel {
                    style: LabelStyle::Secondary,
                    span: self.secondary,
                    message: "parameter declared here".into(),
                }],
                helps: Vec::new(),
                notes: Vec::new(),
                suggestions,
            },
            Trigger {
                code: "E0204".into(),
                range: range(&self.input, self.primary.range).unwrap(),
                member_message: None,
            },
        )
        .collect()
    }

    fn offers(&self, candidates: Vec<Candidate>) -> Vec<Offer> {
        let request = RequestInput {
            open_files: &[],
            module_files: None,
            owner_versions: &[],
            views: &[],
            lexical: None,
            client: ClientFeatures {
                document_changes: true,
                code_action_edit: true,
                ..Default::default()
            },
            workspace: Some(&self.workspace),
            inlay_hints: Default::default(),
            hint_stamp: None,
            code_lens: Default::default(),
            completion: Default::default(),
            format: None,
            generation: 1,
        };
        edits::offers(
            &self.input,
            &request,
            &self.workspace,
            candidates,
            &CancellationToken::default(),
        )
        .unwrap()
    }
}

fn edit(span: FileSpan, replacement: &str) -> SourceEdit {
    SourceEdit {
        span,
        replacement: replacement.into(),
    }
}

#[test]
fn multipart_edits_require_every_target_and_use_its_version_and_utf16_coordinates() {
    let mut example = Example::new();
    let proposal = |target| {
        Suggestion::new(
            "change both".into(),
            vec![edit(target, "b"), edit(example.primary, "a")],
            Applicability::MachineApplicable,
        )
        .unwrap()
    };
    let action = example
        .offers(example.candidates(vec![proposal(example.secondary)]))
        .pop()
        .unwrap()
        .action;
    let changes = action.edit.unwrap();
    assert!(changes.changes.is_none());
    let Some(DocumentChanges::Edits(documents)) = changes.document_changes else {
        panic!("expected versioned edits");
    };
    assert_eq!(documents.len(), 2);
    for (document, uri, version, line, column, text) in [
        (&documents[0], "untitled:caller", 3, 0, 2, "a"),
        (&documents[1], "untitled:callee", 9, 1, 1, "b"),
    ] {
        assert_eq!(document.text_document.uri.as_str(), uri);
        assert_eq!(document.text_document.version, Some(version));
        let span = Range::new(Position::new(line, column), Position::new(line, column + 1));
        assert_eq!(
            document.edits,
            [OneOf::Left(TextEdit::new(span, text.into()))]
        );
    }

    let mut invalid = example.secondary;
    invalid.range.start = 6; // Inside the multibyte character preceding y.
    let stale = FileSpan {
        revision: Revision(44),
        ..example.secondary
    };
    let rejected = example.candidates(vec![proposal(invalid), proposal(stale)]);
    assert!(example.offers(rejected).is_empty());
    example.workspace.open.remove(&example.secondary.file);
    assert!(
        example
            .offers(example.candidates(vec![proposal(example.secondary)]))
            .is_empty()
    );
}

#[test]
fn secondary_evidence_invalidates_an_unchanged_single_file_fix() {
    let mut example = Example::new();
    let suggestion = Suggestion::new(
        "change argument".into(),
        vec![edit(example.primary, "a")],
        Applicability::MaybeIncorrect,
    )
    .unwrap();
    let actions = |example: &Example| example.offers(example.candidates(vec![suggestion.clone()]));
    let original = actions(&example).pop().unwrap();
    assert_eq!(original.action.is_preferred, Some(false));

    example
        .workspace
        .open
        .get_mut(&example.secondary.file)
        .unwrap()
        .version = 10;
    let updated = actions(&example).pop().unwrap();
    assert_eq!(updated.action.edit, original.action.edit);
    assert!(!updated.matches(&original.action, &original.stamp));

    example.secondary.range = Span::new(4, 7);
    let moved = actions(&example).pop().unwrap();
    assert!(!moved.matches(&updated.action, &updated.stamp));
    example.secondary.revision = Revision(44);
    assert!(actions(&example).is_empty());
}

#[test]
fn agree_on_evidence_before_deduplicating_edits_and_keep_distinct_alternatives() {
    let mut example = Example::new();
    let suggestion = |title: &str, replacement: &str, applicability| {
        Suggestion::new(
            title.into(),
            vec![edit(example.primary, replacement)],
            applicability,
        )
        .unwrap()
    };
    let shared = || {
        vec![
            suggestion("replace x", "a", Applicability::MaybeIncorrect),
            suggestion("also replace x", "a", Applicability::MaybeIncorrect),
            suggestion("replace x", "b", Applicability::MaybeIncorrect),
            suggestion("fill in", "c", Applicability::HasPlaceholders),
            suggestion("consider", "d", Applicability::Unspecified),
        ]
    };
    let mut first = shared();
    first.insert(
        0,
        suggestion("context specific", "a", Applicability::MachineApplicable),
    );
    let mut agreed = None;
    edits::intersect(&mut agreed, example.candidates(first));
    edits::intersect(&mut agreed, example.candidates(shared()));
    let accepted = example.offers(agreed.unwrap());
    assert_eq!(accepted.len(), 2);
    let (a, b) = (&accepted[0], &accepted[1]);
    assert_eq!(a.action.title, "replace x");
    assert_eq!(a.action.title, b.action.title);
    assert_ne!(a.action.edit, b.action.edit);
    assert!(!a.matches(&b.action, &b.stamp));

    let mut agreed = Some(example.candidates(shared()));
    example.secondary.range = Span::new(4, 7);
    edits::intersect(&mut agreed, example.candidates(shared()));
    assert!(agreed.unwrap().is_empty());
}

#[test]
fn conflicting_index_edits_do_not_leave_a_partial_action() {
    let example = Example::new();
    let plan = EditPlan {
        title: "organize".into(),
        target: None,
        edits: ["a", "b"]
            .into_iter()
            .map(|text| imports::SourceEdit {
                span: Span::new(0, 0),
                text: text.into(),
            })
            .collect(),
    };
    let candidate = Candidate::indexed(&example.input, Selector::Organize, plan);
    assert!(example.offers(vec![candidate]).is_empty());
}
