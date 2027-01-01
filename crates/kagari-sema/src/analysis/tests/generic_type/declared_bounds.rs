use crate::tests::{analyze_with_foundation, analyze_with_standard};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use rstest::rstest;
use std::fmt::Write;

const SINK: &str = "impl<T> Accept<Result<T, String>> for Sink {}";
const BLANKET: &str = "impl<T, C> Accept<Result<T, String>> for C {}";

fn application(rows: &str, target: &str) -> SourceFile {
    SourceFile::new(
        "declared-bounds.kgr",
        format!(
            "trait Accept<T> {{}} struct Sink {{}} {rows}
             fn apply<T, C: Accept<T>>(value: T, target: C) {{}}
             fn main() {{ apply(Ok(42), {target}); }}"
        ),
    )
}

fn assert_inferred_result(source: &SourceFile) {
    let analysis = analyze_with_standard(source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let ok = module
        .nodes
        .expressions()
        .find_map(|(id, expr)| {
            let span = module.expr_span(id);
            (matches!(expr.kind, ExprKind::Call { .. })
                && &source.text()[span.start..span.end] == "Ok(42)")
                .then_some(id)
        })
        .unwrap();
    let ty = facts.typed.type_table.expr_type(ok).unwrap();
    let TyKind::Enum(result) = ty.kind() else {
        panic!("{ty:?}")
    };
    assert_eq!(result.declaration, binding::result_declaration());
    assert_eq!(
        result.arguments,
        [
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::String)
        ]
    );
    assert!(analysis.into_codegen().is_ok());
}

#[rstest]
#[case::at_budget(4095, false, false)]
#[case::over_budget(4096, false, false)]
#[case::over_budget_reversed(4097, false, true)]
#[case::nested(2047, true, false)]
fn disjoint_receivers_do_not_spend_inference_checks(
    #[case] count: usize,
    #[case] nested: bool,
    #[case] sink_last: bool,
) {
    // All inputs have the same Result head. T needs the call input, so
    // discovery by receiver alone cannot supply the missing error argument.
    let mut rows = String::new();
    for i in 0..count {
        writeln!(
            rows,
            "struct Other{i} {{}} impl Accept<Result<bool, String>> for Other{i} {{}}"
        )
        .unwrap();
    }
    if sink_last {
        rows.push_str(SINK);
    } else {
        rows.insert_str(0, SINK);
    }
    let target = if nested {
        // Two scans of 2,049 rows used to exhaust one shared traversal budget.
        rows.push_str(
            "struct Wrap<C> { val inner: C } impl<T, C: Accept<T>> Accept<T> for Wrap<C> {}",
        );
        "Wrap { inner: Sink {} }"
    } else {
        "Sink {}"
    };
    assert_inferred_result(&application(&rows, target));
}

#[test]
fn disjoint_first_inputs_do_not_spend_inference_checks() {
    let mut rows = String::from(SINK);
    for i in 0..4096 {
        writeln!(
            rows,
            "struct Tag{i}<T> {{}} impl<T> Accept<Tag{i}<T>> for Sink {{}}"
        )
        .unwrap();
    }
    assert_inferred_result(&application(&rows, "Sink {}"));
}

#[rstest]
#[case::at_budget(4095, true)]
#[case::over_budget(4096, false)]
fn same_receiver_head_with_open_input_charges_before_matching(
    #[case] count: usize,
    #[case] inferred: bool,
) {
    // K has no head. Every Sink row must be charged, even if its inner
    // argument later fails to match. Never commit the unique prefix on exhaustion.
    let mut text = String::from(
        "struct Sink<A> {} trait Accept<K, T> {} impl<T> Accept<bool, T> for Sink<i32> {}
         fn choose<K, T, C: Accept<K, T>>(value: T, target: C) -> K { loop {} }
         fn run(sink: Sink<i32>) { val key = choose(true, sink); }",
    );
    for i in 0..count {
        writeln!(
            text,
            "struct Tag{i} {{}} impl Accept<Tag{i}, bool> for Sink<Tag{i}> {{}}"
        )
        .unwrap();
    }
    let source = SourceFile::new("same-head.kgr", text);
    let analysis = analyze_with_foundation(&source).unwrap();
    if inferred {
        assert!(
            analysis.diagnostics().is_empty(),
            "{:?}",
            analysis.diagnostics()
        );
        let facts = analysis.facts();
        let (call, _) = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
            .unwrap();
        assert_eq!(
            facts.typed.type_table.expr_type(call),
            Some(Ty::builtin(BuiltinType::Bool))
        );
        assert!(analysis.into_codegen().is_ok());
    } else {
        assert!(
            analysis.diagnostics().iter().any(|d| matches!(
                &d.kind, DiagnosticKind::CannotInferGenericArgument { function_name, parameter }
                    if function_name == "choose" && parameter == "K"
            )),
            "{:?}",
            analysis.diagnostics()
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn blanket_receiver_supplies_the_missing_argument() {
    assert_inferred_result(&application(BLANKET, "Sink {}"));
}

#[rstest]
#[case::blanket_first(true)]
#[case::exact_first(false)]
fn competing_blanket_and_exact_shapes_do_not_choose_by_order(#[case] blanket_first: bool) {
    let exact = "impl<T> Accept<Result<T, bool>> for Sink {}";
    let rows = if blanket_first {
        [BLANKET, exact]
    } else {
        [exact, BLANKET]
    };
    let analysis = analyze_with_standard(&application(&rows.join("\n"), "Sink {}")).unwrap();
    assert!(
        analysis.diagnostics().iter().any(|d| matches!(
            &d.kind, DiagnosticKind::CannotInferGenericArgument { function_name, parameter }
                if function_name == "Result::Ok" && parameter == "E"
        )),
        "{:?}",
        analysis.diagnostics()
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn caller_bound_takes_priority_over_a_competing_blanket_shape() {
    assert_inferred_result(&SourceFile::new(
        "caller-bound.kgr",
        include_str!("../../../../tests/fixtures/analysis/caller-bound.kgr"),
    ));
}

#[test]
fn projected_first_input_disambiguates_the_inferred_error() {
    assert_inferred_result(&SourceFile::new(
        "projected-bound.kgr",
        include_str!("../../../../tests/fixtures/analysis/projected-bound.kgr"),
    ));
}
