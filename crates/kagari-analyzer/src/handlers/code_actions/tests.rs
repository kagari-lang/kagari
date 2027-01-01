//! Suggestions not yet emitted by a language rule, exercised at the LSP boundary.

use super::*;
use crate::{handlers::lifecycle::ClientFeatures, state::text::OpenDocument};
use kagari_analyzer::workspace::include_builtins;
use kagari_core_source::include_foundation;
use kagari_sema::db::SemanticDb;
use kagari_source::{
    diagnostic::Severity,
    identity::FileSpan,
    presentation::{
        Applicability, DiagnosticLabel, DiagnosticRecord, LabelStyle, Suggestion,
        TextEdit as SourceEdit,
    },
    source_database::SourceSnapshot,
};
use lsp_types::{
    CodeActionContext, Diagnostic, DocumentChanges, OneOf, Position, TextDocumentIdentifier,
    TextEdit,
};
use serde_json::from_value;
use std::sync::Arc;

#[test]
fn owner_versions_depend_on_the_rewrite_selector_not_the_wire_kind() {
    let range = Range::default();
    let annotation = Selector::Annotation(range);
    assert!(!annotation.needs_owner_versions());
    for selector in [
        Selector::GenerateImpl(range),
        Selector::InvertIf(range),
        Selector::IfValToMatch(range),
    ] {
        assert_eq!(selector.kind(), annotation.kind());
        assert!(selector.needs_owner_versions());
        assert!(!selector.query().refactors.annotation);
    }
}

struct Example {
    input: Arc<SourceFile>,
    primary: FileSpan,
    secondary: FileSpan,
    workspace: WorkspaceInputs,
}

impl Example {
    fn new() -> Self {
        Self::with_text("🧵x")
    }

    fn with_text(text: &str) -> Self {
        let input = Arc::new(SourceFile::new("untitled:caller", text));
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

    fn request(&self) -> RequestInput<'_> {
        RequestInput {
            open_files: &[],
            module_files: None,
            owner_versions: &[],
            views: &self.workspace.views,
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
        }
    }

    fn offers(&self, candidates: Vec<Candidate>) -> Vec<Offer> {
        edits::offers(
            &self.input,
            &self.request(),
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
fn nested_empty_list_owns_the_caret_even_when_no_safe_call_exists() {
    let cancel = CancellationToken::default();
    let fixture = include_str!("../../../tests/fixtures/lsp/match-arms.kgr");
    for blocked in [false, true] {
        let branch = if blocked {
            "val todo = 0; val core = 0; match input {}"
        } else {
            "match input {}"
        };
        let text = fixture.replace(
            "match input {};",
            &format!("match (if true {{ {branch} }} else {{ input }}) {{}};"),
        );
        let mut example = Example::with_text(&text);
        let input = &example.input;
        let physical = SourceSnapshot::single_file(input.clone());
        let view = SemanticDb::default()
            .snapshot(
                include_foundation(physical.clone(), &cancel).unwrap(),
                &cancel,
            )
            .unwrap();
        let inner = text.rfind("match input {").unwrap() + "match input {".len();
        let outer = text.rfind("{};").unwrap() + 1;
        let span = view
            .diagnostics(input.id(), &cancel)
            .unwrap()
            .into_iter()
            .filter(|d| d.kind.code() == "E0301")
            .filter_map(|d| d.span)
            .find(|s| s.start < inner && inner < s.end)
            .expect("outer E0301 must cover the caret");
        example.workspace.physical = physical;
        example.workspace.views.push(Arc::new(view));

        let request = example.request();
        let actions = |at, kind| {
            let params = CodeActionParams {
                text_document: TextDocumentIdentifier::new(example.input.name().parse().unwrap()),
                range: range(&example.input, Span::new(at, at)).unwrap(),
                context: CodeActionContext {
                    only: Some(vec![kind]),
                    diagnostics: vec![Diagnostic {
                        range: range(&example.input, span).unwrap(),
                        code: Some(NumberOrString::String("E0301".into())),
                        source: Some("kagari".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };
            from_value::<Vec<CodeAction>>(run(&example.input, &request, params, &cancel).unwrap())
                .unwrap()
        };
        let assert_edit = |at, expected| {
            let candidates = actions(at, CodeActionKind::QUICKFIX);
            let [action] = candidates.as_slice() else {
                panic!("expected one match action: {candidates:?}")
            };
            let resolved: CodeAction = from_value(
                resolve(
                    &example.input,
                    &request,
                    resolve_request(action.clone()).unwrap(),
                    &cancel,
                )
                .unwrap(),
            )
            .unwrap();
            let Some(DocumentChanges::Edits(documents)) = resolved.edit.unwrap().document_changes
            else {
                panic!("versioned edit required")
            };
            let [OneOf::Left(edit)] = documents[0].edits.as_slice() else {
                panic!("one insertion required")
            };
            assert_eq!(
                edit.range,
                range(&example.input, Span::new(expected, expected)).unwrap()
            );
        };
        assert_edit(text.find("if true").unwrap(), outer);
        assert!(actions(inner, CodeActionKind::REFACTOR).is_empty());
        if blocked {
            assert!(actions(inner, CodeActionKind::QUICKFIX).is_empty());
        } else {
            assert_edit(inner, inner);
        }
    }
}

#[test]
fn match_arm_replay_distinguishes_selections_even_for_identical_edits() {
    let example = Example::new();
    let range = range(&example.input, example.primary.range).unwrap();
    let diagnostic = Trigger::new(range, "E0301".into(), String::new);
    let offer = |selection, diagnostic| {
        let selector = Selector::MatchArms {
            selection,
            diagnostic,
        };
        let replay = selector.query();
        assert_eq!(replay.range, selection);
        assert_eq!(replay.empty_match, replay.compiler.is_empty());
        let plan = EditPlan {
            title: "Add missing match arms with TODOs".into(),
            target: None,
            edits: vec![imports::SourceEdit {
                span: example.primary.range,
                text: "same edit".into(),
            }],
        };
        example
            .offers(vec![Candidate::indexed(&example.input, selector, plan)])
            .pop()
            .unwrap()
    };
    let a = Range::new(range.start, range.start);
    let b = Range::new(range.end, range.end);
    let caret = offer(a, None);
    let changed = offer(b, None);
    let triggered = offer(a, Some(diagnostic.clone()));
    let selected = offer(range, Some(diagnostic));
    assert!(!changed.matches(&caret.action, &caret.stamp));
    assert!(!triggered.matches(&caret.action, &caret.stamp));
    assert!(!selected.matches(&triggered.action, &triggered.stamp));
}

#[test]
fn extract_intersection_and_replay_require_the_same_local_proof() {
    let text = include_str!("../../../tests/fixtures/lsp/protocol-extract.kgr");
    let example = Example::with_text(text);
    let input = &example.input;
    let cancel = CancellationToken::default();
    let physical = SourceSnapshot::single_file(input.clone());
    let view = SemanticDb::default()
        .snapshot(include_builtins(physical, &cancel).unwrap(), &cancel)
        .unwrap();
    let start = text.find("price * count").unwrap();
    let product = Span::new(start, start + "price * count".len());
    let sum = Span::new(start, start + "price * count + fee".len());
    let plan = |span| {
        code_actions::extract(&view, input, span, &cancel)
            .unwrap()
            .unwrap_or_else(|| panic!("expected extraction at {span:?}"))
    };
    let original = plan(product);
    // Hold the selector, edit bytes and workspace fixed; change only the proof.
    let mut other = original.clone();
    other.target = plan(sum).target;
    let candidate = |plan| {
        Candidate::indexed(
            input,
            Selector::Extract(range(input, product).unwrap()),
            plan,
        )
    };
    let mut agreed = Some(vec![candidate(original.clone())]);
    edits::intersect(&mut agreed, vec![candidate(other.clone())]);
    assert!(agreed.unwrap().is_empty());
    let offer = |plan| example.offers(vec![candidate(plan)]).pop().unwrap();
    let issued = offer(original);
    assert!(!offer(other).matches(&issued.action, &issued.stamp));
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
