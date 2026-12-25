use crate::ide::{
    code_actions::semantic_fixes,
    imports::{self, ImportQuery},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_core_source::include_foundation;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::names::NameNamespace;

const API: &str = include_str!("../../../tests/fixtures/lsp/actions-api.kgr");
const ROOT: &str = include_str!("../../../tests/fixtures/lsp/actions-completion.kgr");
const CONFLICT: &str = include_str!("../../../tests/fixtures/lsp/actions-namespace-conflict.kgr");
const TRAIT: &str = include_str!("../../../tests/fixtures/lsp/actions-trait.kgr");

#[test]
fn auto_import_edits_merge_groups_and_preserve_both_namespaces() {
    let cancel = CancellationToken::default();
    let grouped = ROOT
        .replace("mod api;", "mod api;\n\nuse crate::api::{alpha};")
        .replace("hel()", "helper()");
    let (view, id) = analyze(&grouped, &cancel);
    let input = view.source(id).unwrap();
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let plans = diagnostics
        .iter()
        .flat_map(|diagnostic| semantic_fixes(&view, input, diagnostic, None, &cancel).unwrap())
        .collect::<Vec<_>>();
    let [plan] = plans.as_slice() else {
        panic!("{plans:?}")
    };
    let [edit] = plan.edits.as_slice() else {
        panic!("{plan:?}")
    };
    let mut merged = grouped.clone();
    merged.replace_range(edit.span.start..edit.span.end, &edit.text);
    assert_eq!(merged, grouped.replace("{alpha}", "{alpha, helper}"));
    let (merged, id) = analyze(&merged, &cancel);
    assert!(merged.diagnostics(id, &cancel).unwrap().is_empty());

    let (view, id) = analyze(CONFLICT, &cancel);
    let input = view.source(id).unwrap();
    let at = CONFLICT.find("Tok)").unwrap();
    let span = Span::new(at, at + "Tok".len());
    let candidates = imports::suggestions(
        &view,
        input,
        ImportQuery {
            span,
            spelling: "Tok",
            namespace: NameNamespace::Type,
            exact: false,
        },
        None,
        &cancel,
    )
    .unwrap();
    let [candidate] = candidates.as_slice() else {
        panic!("{candidates:?}")
    };
    assert_eq!(candidate.replacement, "crate::api::Token");
    assert!(candidate.import.is_none());
    let mut edited = CONFLICT.to_owned();
    edited.replace_range(span.start..span.end, &candidate.replacement);
    let (edited, id) = analyze(&edited, &cancel);
    assert!(edited.diagnostics(id, &cancel).unwrap().is_empty());
}

#[test]
fn trait_stub_applies_the_implementation_type_arguments() {
    let cancel = CancellationToken::default();
    let (view, id) = analyze(TRAIT, &cancel);
    let input = view.source(id).unwrap();
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let diagnostic = diagnostics.iter().find(|diagnostic| {
        matches!(&diagnostic.kind, DiagnosticKind::TraitMethodMismatch { method_name, .. } if method_name == "read")
    }).unwrap_or_else(|| panic!("{diagnostics:?}"));
    let plans = semantic_fixes(&view, input, diagnostic, None, &cancel).unwrap();
    let [plan] = plans.as_slice() else {
        panic!("{plans:?}: {diagnostics:?}")
    };
    let [edit] = plan.edits.as_slice() else {
        panic!("{plan:?}")
    };
    let mut implemented = TRAIT.to_owned();
    implemented.replace_range(edit.span.start..edit.span.end, &edit.text);
    let (view, id) = analyze(&implemented, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{implemented}\n{diagnostics:?}");
}

#[test]
fn making_a_local_writable_requires_safe_writes_and_unchanged_capture_semantics() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/actions-bindings.kgr");
    let cancel = CancellationToken::default();
    let input = INPUT
        .replace("var /* count */", "val /* count */")
        .replace('\n', "\r\n");
    for (extra, expected) in [
        ("current = 4;", true),
        ("current = false;", false),
        ("val read = || current;", false),
        ("val read = async { current };", false),
    ] {
        let source = input.replace("current += step;", &format!("current += step; {extra}"));
        let (view, file) = analyze(&source, &cancel);
        let errors = view.diagnostics(file, &cancel).unwrap();
        let start = source.find("current +=").unwrap();
        let assignment = errors
            .iter()
            .find(|error| {
                matches!(error.kind, DiagnosticKind::InvalidAssignmentTarget { .. })
                    && error.span == Some(Span::new(start, start + "current".len()))
            })
            .unwrap_or_else(|| panic!("{source}: {errors:?}"));
        let fixes =
            semantic_fixes(&view, view.source(file).unwrap(), assignment, None, &cancel).unwrap();
        if !expected {
            assert!(fixes.is_empty(), "{source}: {fixes:?}");
            continue;
        }
        let [plan] = fixes.as_slice() else {
            panic!("{fixes:?}")
        };
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}")
        };
        let mut repaired = source.clone();
        repaired.replace_range(edit.span.start..edit.span.end, &edit.text);
        assert_eq!(
            repaired,
            source.replacen("val /* count */", "var /* count */", 1)
        );
        let (view, file) = analyze(&repaired, &cancel);
        assert!(view.diagnostics(file, &cancel).unwrap().is_empty());
    }
}

fn analyze(text: &str, cancel: &CancellationToken) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let module = ModuleIdentity::root("actions");
    sources
        .bind_module("/editor/root.kgr", module.clone())
        .unwrap();
    sources
        .bind_module("/editor/api.kgr", module.child("api").unwrap())
        .unwrap();
    let input = sources
        .set("/editor/root.kgr", text.into(), SourceLayer::Overlay)
        .unwrap();
    sources
        .set("/editor/api.kgr", API.into(), SourceLayer::Overlay)
        .unwrap();
    let snapshot = include_foundation(sources.snapshot(), cancel).unwrap();
    let view = SemanticDb::default().snapshot(snapshot, cancel).unwrap();
    (view, input)
}
