use super::{EditPlan, EditTarget, extract, local::Step};
use crate::{
    AnalyzerQueries,
    query_tests::{fixture_module, project_packages, set_fixture, with_foundation},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
};
use kagari_source::{identity::FileId, source_database::SourceDatabase};
use kagari_types::{language::Protocol, scalar::BuiltinType};
use std::collections::HashSet;

const PRODUCT: &str = include_str!("../../../tests/fixtures/lsp/extract-product.kgr");
const UNSAFE: &str = include_str!("../../../tests/fixtures/lsp/extract-unsafe.kgr");
const SCOPE: &str = include_str!("../../../tests/fixtures/lsp/extract-scope.kgr");

fn project(text: &str) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), text);
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    (view, file)
}

fn checked(text: &str) -> (ProjectView, FileId) {
    let (view, file) = project(text);
    let diagnostics = view.diagnostics(file, &Default::default()).unwrap();
    assert!(diagnostics.is_empty(), "{text}\n{diagnostics:?}");
    (view, file)
}

fn select(text: &str, part: &str) -> Span {
    let start = text.find(part).unwrap();
    Span::new(start, start + part.len())
}

fn plan(view: &ProjectView, file: FileId, span: Span) -> Option<EditPlan> {
    extract(view, view.source(file).unwrap(), span, &Default::default()).unwrap()
}

fn apply(text: &str, plan: &EditPlan) -> String {
    assert_eq!(plan.title, "Extract variable");
    let mut result = text.to_owned();
    let mut next = usize::MAX;
    for edit in plan.edits.iter().rev() {
        assert!(edit.span.end <= next && edit.span.start < next);
        next = edit.span.start;
        result.replace_range(edit.span.start..edit.span.end, &edit.text);
    }
    result
}

#[test]
fn product_stays_first_once_with_checked_dispatch_and_original_parameter_sites() {
    let text = format!("use core::ops::Mul;\n{PRODUCT}")
        .replace("price * count", "price * price * count")
        .replace('\n', "\r\n");
    let (view, file) = project(&text);
    let selection = select(&text, " price * price * count ");
    let action = plan(&view, file, selection).unwrap();
    assert!(view.module(file).unwrap().checked_analysis().is_none());
    let Some(EditTarget::Local(evidence)) = &action.target else {
        panic!("{action:?}")
    };
    let [
        Step::Intrinsic { method: add, .. },
        Step::Intrinsic {
            method: mul,
            site: outer,
            inputs,
            output,
            ..
        },
        Step::Intrinsic {
            method: repeated,
            site: inner,
            ..
        },
        Step::Parameter(_, price, _),
        Step::Parameter(_, again, _),
        Step::Parameter(_, count, _),
    ] = &evidence.steps[..]
    else {
        panic!("{evidence:?}")
    };
    assert_eq!((add.name(), mul.name()), (Some("add"), Some("mul")));
    assert_eq!(*inputs, [BuiltinType::I32; 2]);
    assert_eq!(*output, BuiltinType::I32);
    assert_eq!(mul, repeated);
    assert_eq!(&text[outer.clone()], "price * price * count");
    assert_eq!(&text[inner.clone()], "price * price");
    assert_eq!(price, again);
    assert_ne!(price, count);
    let fixed = apply(&text, &action);
    assert_eq!(
        fixed,
        text.replace(
            "return price * price * count",
            "val extracted = price * price * count;\r\n    return extracted"
        )
    );
    let (updated, file) = checked(&fixed);
    for (read, name) in [
        ("extracted +", "extracted"),
        ("price *", "price"),
        ("count;", "count"),
    ] {
        let target = updated
            .queries()
            .definition_at(file, fixed.find(read).unwrap(), &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(target.origin.range, select(&fixed, name));
        assert_eq!(target.origin.file, file);
    }
}

#[test]
fn parentheses_and_statement_ownership_survive_each_splice() {
    let (view, file) = checked(PRODUCT);
    let binding = plan(&view, file, select(PRODUCT, "(n + 1i32)")).unwrap();
    let tail = plan(&view, file, select(PRODUCT, "n * n")).unwrap();
    assert_eq!(tail.edits.len(), 1);
    for (action, before, after) in [
        (
            binding,
            "val subtotal = (n + 1i32)",
            "val extracted = (n + 1i32);\n    val subtotal = extracted",
        ),
        (
            tail,
            "n * n + subtotal",
            "val extracted = n * n;\n    extracted + subtotal",
        ),
    ] {
        let fixed = apply(PRODUCT, &action);
        assert_eq!(fixed, PRODUCT.replace(before, after));
        checked(&fixed);
    }
    let text = PRODUCT.replace(
        "\n    return price * count + fee;",
        "return(price * count);",
    );
    let (view, file) = checked(&text);
    let fixed = apply(
        &text,
        &plan(&view, file, select(&text, "(price * count)")).unwrap(),
    );
    assert!(fixed.contains("{val extracted = (price * count); return extracted;"));
    checked(&fixed);

    // A non-breaking space is a lexical separator, not a line break.
    let attached = text.replace("count);", "count);\u{a0}/*note*/");
    let (view, file) = checked(&attached);
    assert_eq!(
        plan(&view, file, select(&attached, "(price * count)")),
        None
    );
}

#[test]
fn direct_arithmetic_agrees_across_arenas_but_not_different_scalar_applications() {
    let mut sources = SourceDatabase::default();
    let shared = PRODUCT
        .split_once("fn total")
        .unwrap()
        .0
        .replace("i32", "dep::Price");
    let text = shared.as_str();
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), text);
    for (package, scalar) in [("small", "i32"), ("large", "i64")] {
        set_fixture(
            &mut sources,
            package,
            fixture_module(package, &[]),
            &format!("pub type Price = {scalar};"),
        );
    }
    let action = |package| {
        let view = SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &Default::default(),
            )
            .unwrap();
        plan(&view, file, select(text, "price * count")).unwrap()
    };
    let first = action("small");
    let second = action("large");
    assert_eq!(first.edits, second.edits);
    let evidence = |plan: EditPlan| {
        let Some(EditTarget::Local(evidence)) = plan.target else {
            panic!()
        };
        evidence
    };
    let small = evidence(first);
    assert!(matches!(
        &small.steps[..],
        [
            Step::Direct(_, Protocol::Add, BuiltinType::I32),
            Step::Direct(_, Protocol::Mul, BuiltinType::I32),
            ..
        ]
    ));
    let set = HashSet::from([small]);
    assert!(set.contains(&evidence(action("small"))));
    assert!(!set.contains(&evidence(second)));
}

#[test]
fn generated_binding_avoids_glob_constructors_modules_and_nested_patterns() {
    let (view, file) = checked(SCOPE);
    let fixed = apply(SCOPE, &plan(&view, file, select(SCOPE, "n * n")).unwrap());
    assert_eq!(
        fixed,
        SCOPE.replace(
            "val amount = n * n;",
            "val extracted6 = n * n;\n    val amount = extracted6;"
        )
    );
    let (view, file) = checked(&fixed);
    for (read, name) in [("extracted6;", "extracted6"), ("extracted3}", "extracted3")] {
        let target = view
            .queries()
            .definition_at(file, fixed.find(read).unwrap(), &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(target.origin.range, select(&fixed, name));
    }
}

#[test]
fn refuse_non_first_or_contextual_operands_in_valid_bodies() {
    let (view, file) = checked(UNSAFE);
    for part in [
        "a * n",
        "a == a",
        "16777217.0",
        "128i8",
        "BASE * n",
        "later * n",
        "1i32 + 2i32",
        "pair(custom, n * n)",
        "enabled && n * n > 0",
        "self.value * n",
    ] {
        assert_eq!(plan(&view, file, select(UNSAFE, part)), None, "{part}");
    }
    // At n = i32::MAX the earlier division traps first in `later`, but
    // multiplication traps first in the return. The assignment must run key() first.
    let product = "n * n";
    let last = UNSAFE.rfind(product).unwrap();
    for (at, operand) in UNSAFE[..last].match_indices(product) {
        assert_eq!(
            plan(&view, file, Span::new(at, at + operand.len())),
            None,
            "{at}"
        );
    }
    let action = plan(&view, file, Span::new(last, last + product.len())).unwrap();
    let fixed = apply(UNSAFE, &action);
    assert_eq!(
        fixed,
        UNSAFE.replace(
            "return n * n + 1i32 / (n - n);",
            "val extracted = n * n;\n    return extracted + 1i32 / (n - n);"
        )
    );
    checked(&fixed);
}

#[test]
fn reject_partial_ranges_attached_comments_recovery_and_cancelled_requests() {
    let (view, file) = project(PRODUCT);
    for part in [
        "rice * count",
        "price * coun",
        "price * count +",
        "return price * count + fee;",
        "",
        "   ",
        "(n + 1i32",
        "1i32)",
    ] {
        assert_eq!(plan(&view, file, select(PRODUCT, part)), None, "{part}");
    }
    assert_eq!(plan(&view, file, Span::new(1, usize::MAX)), None);
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        extract(
            &view,
            view.source(file).unwrap(),
            select(PRODUCT, "price * count"),
            &cancel
        ),
        Err(AnalysisError::Cancelled)
    ));
    for replacement in [
        "// attached\n    return price * count + fee;",
        "return price * count + fee; // note",
        "return price * count + missing;",
        "return price * count + ;",
        "return price /* amount */ * count + fee;",
    ] {
        let text = PRODUCT.replace("return price * count + fee;", replacement);
        let (view, file) = project(&text);
        let start = text.find("price ").unwrap();
        let end = text.find("count +").unwrap() + "count".len();
        assert_eq!(
            plan(&view, file, Span::new(start, end)),
            None,
            "{replacement}"
        );
    }
}
