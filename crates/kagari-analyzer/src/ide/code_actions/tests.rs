use crate::{
    AnalyzerQueries,
    ide::{
        code_actions::semantic_fixes,
        imports::{self, ImportQuery},
    },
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
        .flat_map(|diagnostic| {
            semantic_fixes(&view, input, diagnostic, Default::default(), &cancel).unwrap()
        })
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
        Default::default(),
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
fn a_named_import_must_not_turn_a_pattern_binding_into_a_variant_test() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/actions-pattern-import.kgr");
    let cancel = CancellationToken::default();
    let (view, id) = analyze(SOURCE, &cancel);
    let input = view.source(id).unwrap();
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let mut applied = SOURCE.to_owned();
    let sites = [
        SOURCE.rfind("_active").unwrap(),
        SOURCE.find("_active)").unwrap(),
    ];
    for (index, start) in sites.into_iter().enumerate() {
        let span = Span::new(start, start + "_active".len());
        let diagnostic = diagnostics.iter().find(|d| d.span == Some(span)).unwrap();
        assert!(matches!(
            (index, &diagnostic.kind),
            (0, DiagnosticKind::UnknownName { .. }) | (1, DiagnosticKind::UnknownType { .. })
        ));
        let plans = semantic_fixes(&view, input, diagnostic, Default::default(), &cancel).unwrap();
        let [plan] = plans.as_slice() else {
            panic!("{plans:?}");
        };
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}");
        };
        assert_eq!(edit.span, span);
        assert_eq!(edit.text, "crate::palette::_active");
        applied.replace_range(span.start..span.end, &edit.text);

        let list = view
            .queries()
            .completion(id, start + 3, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let candidate = list
            .imports
            .iter()
            .find(|item| item.label == "_active")
            .unwrap();
        assert_eq!(candidate.replacement, edit.text);
        assert!(candidate.import.is_none());
    }
    let (updated, id) = analyze(&applied, &cancel);
    assert!(updated.diagnostics(id, &cancel).unwrap().is_empty());
    let binding = applied.find("_active if").unwrap();
    let head = updated
        .queries()
        .definition_at(id, binding, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(head.origin.range.start, binding);

    // Only a matching pattern on the actual glob route blocks this use.
    let safe = SOURCE.replace("use super::*;", "use super::Flag;");
    let (view, id) = analyze(&safe, &cancel);
    let list = view
        .queries()
        .completion(
            id,
            safe.rfind("_active").unwrap() + 3,
            None,
            Default::default(),
            &cancel,
        )
        .unwrap()
        .unwrap();
    assert!(
        list.imports
            .iter()
            .any(|item| item.label == "_active" && item.import.is_some())
    );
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
    let plans = semantic_fixes(&view, input, diagnostic, Default::default(), &cancel).unwrap();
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
        let fixes = semantic_fixes(
            &view,
            view.source(file).unwrap(),
            assignment,
            Default::default(),
            &cancel,
        )
        .unwrap();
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

const AGGREGATES: &str = include_str!("../../../tests/fixtures/lsp/actions-missing.kgr");

fn repair(source: &str, code: &str) -> Option<String> {
    let cancel = CancellationToken::default();
    let (view, id) = analyze(source, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let item = diagnostics
        .iter()
        .find(|d| d.kind.code() == code)
        .unwrap_or_else(|| panic!("{source}\n{diagnostics:?}"));
    let plans = semantic_fixes(
        &view,
        view.source(id).unwrap(),
        item,
        Default::default(),
        &cancel,
    )
    .unwrap();
    let [plan] = plans.as_slice() else {
        assert!(plans.is_empty(), "{plans:?}");
        return None;
    };
    let mut result = source.to_owned();
    for edit in plan.edits.iter().rev() {
        result.replace_range(edit.span.start..edit.span.end, &edit.text);
    }
    Some(result)
}

fn check_expressions(source: &str, placeholders: usize) {
    let cancel = CancellationToken::default();
    let (view, id) = analyze(source, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    assert_eq!(diagnostics.len(), placeholders, "{source}\n{diagnostics:?}");
    for diagnostic in &diagnostics {
        let span = diagnostic.span.unwrap();
        assert_eq!(&source[span.start..span.end], "__todo");
        assert_eq!(diagnostic.kind.code(), "E0101");
    }
}

#[test]
fn missing_labels_preserve_existing_effects_and_require_matching_visible_locals() {
    let original = AGGREGATES.replace('\n', "\r\n");
    let partial = original.replace(
        "tick(), // Evaluate once.\r\n        ready,\r\n        amount,",
        "tick() // Evaluate once.",
    );
    let fixed = repair(&partial, "E0222").unwrap();
    assert_eq!(fixed, original);
    check_expressions(&fixed, 0);

    let empty = AGGREGATES.replace("Signal::Hit { ready, amount }", "Signal::Hit {}");
    assert_eq!(repair(&empty, "E0222").unwrap(), AGGREGATES);

    let shadow = empty.replace(
        "Signal::Hit {}",
        "static val amount: i32 = tick();\n    Signal::Hit {}",
    );
    let fixed = repair(&shadow, "E0222").unwrap();
    assert!(
        fixed.contains("Signal::Hit { ready, amount: __todo }"),
        "{fixed}"
    );
    check_expressions(&fixed, 1);
    let occupied = shadow.replace("Signal::Hit {}", "val __todo=1;\n    Signal::Hit {}");
    assert!(repair(&occupied, "E0222").is_none());
    for invalid in [
        "Signal::Hit { ready, ready }",
        "Signal::Hit { typo: ready }",
    ] {
        assert!(repair(&empty.replace("Signal::Hit {}", invalid), "E0222").is_none());
    }
}

#[test]
fn match_arms_use_checked_partial_payload_and_guard_coverage_in_order() {
    let suffix = "        Signal::Pair(..) => 2,\n        Signal::Hit { .. } => 3,\n        Signal::Done => 4,\n";
    let partial = AGGREGATES.replace(suffix, "");
    let fixed = repair(&partial, "E0301").unwrap();
    let expected = suffix
        .replace("=> 2", "=> __todo")
        .replace("=> 3", "=> __todo")
        .replace("=> 4", "=> __todo");
    assert_eq!(fixed, AGGREGATES.replace(suffix, &expected));
    check_expressions(&fixed, 3);
    check_expressions(&fixed.replace("__todo", "0"), 0);

    let aliases = partial.replace("Signal<i32>", "Signal").replace(
        "use crate::events::Signal;",
        "type Other = crate::events::Signal<bool>;\ntype Signal = crate::events::Signal<i32>;",
    );
    let fixed = repair(&aliases, "E0301").unwrap();
    assert!(fixed.contains(&expected), "{fixed}");
    check_expressions(&fixed.replace("__todo", "0"), 0);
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
