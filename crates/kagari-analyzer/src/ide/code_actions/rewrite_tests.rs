use super::{
    EditPlan, EditTarget, generate_impl, if_val_to_match, invert_if,
    local_tests::{apply_edits, checked, project, select},
};
use crate::query_tests::{fixture_module, project_packages, set_fixture};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
};
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceDatabase,
};
use std::collections::HashSet;

const TYPES: &str = include_str!("../../../tests/fixtures/lsp/rewrite-types.kgr");

fn branches() -> String {
    include_str!("../../../tests/fixtures/lsp/rewrite-branches.kgr").replace("\r\n", "\n")
}

type Query = fn(
    &ProjectView,
    &SourceFile,
    Span,
    &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError>;

fn action(text: &str, query: Query, marker: &str) -> EditPlan {
    let (view, file) = checked(text);
    let source = view.source(file).unwrap();
    let at = select(text, marker).start;
    let ask = || query(&view, source, Span::new(at, at), &Default::default()).unwrap();
    let plan = ask().unwrap_or_else(|| panic!("missing action at {marker}"));
    assert_eq!(ask().as_ref(), Some(&plan));
    let Some(EditTarget::Rewrite(evidence)) = &plan.target else {
        panic!()
    };
    assert!(HashSet::from([evidence]).contains(evidence));
    let edited = apply_edits(text, &plan);
    checked(&edited);
    assert_eq!(view.physical_sources().file(file).unwrap().text(), text);
    plan
}

#[test]
fn impl_separates_binders_from_arguments_and_preserves_predicates() {
    for (marker, header) in [
        ("Box", "impl<T> Box<T>"),
        ("Cache", "impl<T: Hash> Cache<T>"),
        ("Pair", "impl<T, U> Pair<T, U> where T: Hash, U: Eq"),
        ("Slot", "impl<T: Eq> Slot<T> where T: Hash"),
        ("Token;", "impl Token"),
        ("Nested", "    impl Nested"),
    ] {
        let plan = action(TYPES, generate_impl, marker);
        assert_eq!(plan.title, "Generate impl");
        let edited = apply_edits(TYPES, &plan);
        assert!(edited.contains(&format!("\n{header} {{")), "{edited}");
        let (view, file) = checked(&edited);
        let at = select(&edited, marker).start;
        assert_eq!(
            generate_impl(
                &view,
                view.source(file).unwrap(),
                Span::new(at, at),
                &Default::default()
            )
            .unwrap(),
            None
        );
    }
}

#[test]
fn reject_non_script_declarations_duplicates_and_unrelated_selections() {
    let (view, file) = checked(TYPES);
    for marker in [
        "Existing",
        "Equivalent",
        "AliasTarget",
        "Marker",
        "key",
        "Filled",
        "code",
        "impl Token",
    ] {
        assert_eq!(
            generate_impl(
                &view,
                view.source(file).unwrap(),
                select(TYPES, marker),
                &Default::default()
            )
            .unwrap(),
            None,
            "{marker}"
        );
    }
    for modifier in ["host", "native"] {
        let text = TYPES.replace("struct Token;", &format!("{modifier} struct Token;"));
        let (view, file) = project(&text);
        assert_eq!(
            generate_impl(
                &view,
                view.source(file).unwrap(),
                select(&text, "Token"),
                &Default::default()
            )
            .unwrap(),
            None
        );
    }
}

#[test]
fn swap_preserves_bindings_and_negates_unordered_comparisons_as_booleans() {
    for (marker, negated) in [
        ("if flag", "if !(flag)"),
        ("if a < b", "if a >= b"),
        ("if x <= y", "if !(x <= y)"),
        ("if left >= right", "if !(left >= right)"),
    ] {
        let plan = action(&branches(), invert_if, marker);
        assert_eq!(plan.title, "Invert if");
        let replacement = &plan.edits[0].text;
        assert!(replacement.starts_with(negated), "{replacement}");
        if marker == "if a < b" {
            assert!(replacement.find("x = b").unwrap() < replacement.find("x = a").unwrap());
        } else {
            assert!(replacement.ends_with("else {\n        1\n    }"));
        }
    }
}

#[test]
fn match_evaluates_once_and_keeps_the_outer_fallback_outside_the_pattern_scope() {
    let text = branches().replace('\n', "\r\n");
    let plan = action(&text, if_val_to_match, "if val Some(fallback)");
    assert_eq!(plan.title, "Convert if val to match");
    let replacement = &plan.edits[0].text;
    assert!(replacement.starts_with("match get(input) {\r\n        Some(fallback) => {"));
    assert_eq!(replacement.matches("get(input)").count(), 1);
    assert!(replacement.contains("_ => {\r\n        fallback\r\n"));
    assert!(!replacement.replace("\r\n", "").contains('\n'));
}

#[test]
fn bare_constructor_remains_a_constructor_and_not_a_fresh_binding() {
    let text = branches()
        .replace("{Option, Some}", "{None, Option, Some}")
        .replace("Some(fallback)", "None");
    let plan = action(&text, if_val_to_match, "if val None");
    assert!(
        plan.edits[0]
            .text
            .contains("None => {\n        fallback + 1")
    );
}

#[test]
fn negation_also_accepts_the_checked_not_intrinsic() {
    let text = branches().replace("use core::ops::Fn;", "use core::ops::{Fn, Not};");
    assert!(
        action(&text, invert_if, "if flag").edits[0]
            .text
            .starts_with("if !(flag)")
    );
}

#[test]
fn reject_wrong_conditions_chains_incomplete_or_unstable_joins() {
    let text = branches();
    let (view, file) = checked(&text);
    for (query, marker) in [
        (invert_if as Query, "if val Some"),
        (if_val_to_match, "if flag"),
        (if_val_to_match, "if val Some(1"),
        (invert_if, "if a {"),
        (invert_if, "if b {"),
        (invert_if, "if flag {}"),
        (invert_if, "if pick"),
    ] {
        let at = select(&text, marker).start;
        assert_eq!(
            query(
                &view,
                view.source(file).unwrap(),
                Span::new(at, at),
                &Default::default()
            )
            .unwrap(),
            None,
            "{marker}"
        );
    }
}

#[test]
fn inference_can_recover_the_wide_literal_but_not_reverse_a_callable_conversion() {
    let text = branches();
    let plan = action(&text, invert_if, "if flag {\n        wide");
    assert!(plan.edits[0].text.ends_with("else {\n        wide\n    }"));
    let swapped = text.replace(
        "if pick {\n        callback\n    } else {\n        object",
        "if !(pick) {\n        object\n    } else {\n        callback",
    );
    let (view, file) = project(&swapped);
    assert!(
        view.diagnostics(file, &Default::default())
            .unwrap()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::IfBranchTypeMismatch { .. }))
    );
}

#[test]
fn reject_recovery_comments_and_stale_or_cancelled_queries() {
    let text = branches();
    for input in [
        text.replace("Some(fallback) =", "Some(fallback) if true ="),
        text.replace("Some(fallback) =", "Some(fallback) /* belongs here */ ="),
        text.replace("Some(fallback) =", "Some(0) | Some(1) ="),
    ] {
        let (view, file) = project(&input);
        assert_eq!(
            if_val_to_match(
                &view,
                view.source(file).unwrap(),
                select(&input, "if val"),
                &Default::default()
            )
            .unwrap(),
            None
        );
    }
    let (view, file) = checked(&text);
    let old = view.source(file).unwrap();
    let sources = view
        .physical_sources()
        .replace_text(file, format!("{text}\n"))
        .unwrap();
    for query in [generate_impl as Query, invert_if, if_val_to_match] {
        let selection = select(&text, "if flag");
        assert_eq!(
            query(
                &view,
                sources.file(file).unwrap(),
                selection,
                &Default::default()
            )
            .unwrap(),
            None
        );
        assert_eq!(
            query(&view, old, Span::new(0, usize::MAX), &Default::default()).unwrap(),
            None
        );
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert!(matches!(
            query(&view, old, selection, &cancel),
            Err(AnalysisError::Cancelled)
        ));
    }
}

#[test]
fn shared_enclosing_function_is_physical_but_a_selected_call_keeps_its_package() {
    for (text, same_scrutinee) in [
        (branches(), false),
        (branches().replace("= get(input)", "= input"), true),
    ] {
        let mut sources = SourceDatabase::default();
        let file = set_fixture(&mut sources, "shared", fixture_module("shared", &[]), &text);
        let physical = sources.snapshot();
        let cancel = CancellationToken::default();
        let owner = |package| {
            let projected = physical
                .project_modules(
                    |_| Some(fixture_module(package, &[])),
                    Default::default(),
                    &cancel,
                )
                .unwrap();
            SemanticDb::default()
                .snapshot(project_packages(projected, &[]), &cancel)
                .unwrap()
        };
        let a = owner("first");
        let b = owner("second");
        assert_ne!(
            a.module(file).unwrap().identity(),
            b.module(file).unwrap().identity()
        );
        let ask = |view: &ProjectView, query: Query, marker| {
            query(
                view,
                physical.file(file).unwrap(),
                select(&text, marker),
                &cancel,
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(ask(&a, invert_if, "if flag"), ask(&b, invert_if, "if flag"));
        let first = ask(&a, if_val_to_match, "if val");
        let second = ask(&b, if_val_to_match, "if val");
        assert_eq!(first.edits, second.edits);
        assert_eq!(first.target == second.target, same_scrutinee);
    }
}

#[test]
fn equal_ids_do_not_hide_different_physical_bounds_or_scrutinee_providers() {
    let mut sources = SourceDatabase::default();
    let app = format!("{TYPES}\n{}", branches())
        .replace("Cache<T: Hash>", "Cache<T: dep::Marker>")
        .replace("= get(input)", "= dep::get(input)")
        .replace(
            "flag: bool, wide: i64",
            "pick_left: bool, left: dep::Token, right: dep::Token",
        )
        .replace(
            "if flag {\n        wide\n    } else {\n        1",
            "if pick_left {\n        left\n    } else {\n        right",
        );
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), &app);
    let provider = format!("{TYPES}\n{}", branches())
        .replace("trait Marker", "pub trait Marker")
        .replace("struct Token;", "pub struct Token;")
        .replace("fn get(", "pub fn get(");
    let owner = |path| {
        let mut backend = SourceDatabase::default();
        set_fixture(
            &mut backend,
            path,
            fixture_module("provider", &[]),
            &provider,
        );
        let snapshot = sources
            .snapshot()
            .include_files(backend.snapshot().files().cloned(), &Default::default())
            .unwrap();
        SemanticDb::default()
            .snapshot(
                project_packages(snapshot, &[("app", "dep", "provider")]),
                &Default::default(),
            )
            .unwrap()
    };
    let a = owner("first");
    let b = owner("second");
    for (query, marker, agree) in [
        (generate_impl as Query, "Cache", false),
        (if_val_to_match, "if val", false),
        (invert_if, "if pick_left", false),
        (invert_if, "if flag", true),
    ] {
        let ask = |view: &ProjectView| {
            query(
                view,
                view.source(file).unwrap(),
                select(&app, marker),
                &Default::default(),
            )
            .unwrap()
            .unwrap_or_else(|| {
                panic!(
                    "{marker}: {:?}",
                    view.diagnostics(file, &Default::default())
                )
            })
        };
        let left = ask(&a);
        let right = ask(&b);
        assert_eq!(left.edits, right.edits);
        assert_eq!(left.target == right.target, agree, "{marker}");
    }
}

#[test]
fn same_edit_different_branch_call_target_requires_owner_disagreement() {
    let mut sources = SourceDatabase::default();
    let text = branches().replace("if flag {\n        1", "if flag {\n        dep::answer()");
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), &text);
    for package in ["a", "b"] {
        set_fixture(
            &mut sources,
            package,
            fixture_module(package, &[]),
            include_str!("../../../tests/fixtures/lsp/context-lib-before.kgr"),
        );
    }
    let ask = |package| {
        let view = SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &Default::default(),
            )
            .unwrap();
        invert_if(
            &view,
            view.source(file).unwrap(),
            select(&text, "if flag"),
            &Default::default(),
        )
        .unwrap()
        .unwrap()
    };
    let a = ask("a");
    let b = ask("b");
    assert_eq!(a.edits, b.edits);
    assert_ne!(a.target, b.target);
}
