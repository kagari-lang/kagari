//! Named declarations and noncapturing callable boundaries.

use crate::tests::analyze_with_standard;
use kagari_hir::hir::{ids::BodyOwner, item::function::FunctionKind};
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};
use rstest::rstest;

#[rstest]
#[case::forward_call(
    "fn outer() -> i32 { val answer = inner(41); fn inner(x: i32) -> i32 { x + 1 } answer }"
)]
#[case::mutual_recursion(
    "fn outer() -> bool { fn even(n: i32) -> bool { if n == 0 { true } else { odd(n - 1) } } fn odd(n: i32) -> bool { if n == 0 { false } else { even(n - 1) } } even(4) }"
)]
#[case::shadowed_generics("fn outer<T>(value: T) -> T { fn id<T>(x: T) -> T { x } id(value) }")]
#[case::contextual_generic_value("fn outer() -> fn(i32) -> i32 { fn id<T>(x: T) -> T { x } id }")]
#[case::explicit_generic_value("fn outer() -> i32 { fn id<T>(x: T) -> T { x } (id::<i32>)(42) }")]
#[case::ordinary_function_value(
    "fn outer() -> fn(i32) -> i32 { fn inc(x: i32) -> i32 { x + 1 } inc }"
)]
#[case::block_shadowing(
    "fn outer() -> i32 { fn f() -> i32 { 1 } val f = || 2; { fn f() -> i32 { 3 } f(); } f() }"
)]
#[case::returned_capture(
    "fn outer() -> fn() -> i32 { fn make(x: i32) -> fn() -> i32 { || x } make(42) }"
)]
#[case::closure_local(
    "fn outer() -> i32 { val closure = || { fn inner() -> i32 { 42 } inner() }; closure() }"
)]
#[case::method_local(
    "struct S {} impl S { fn method(self) -> i32 { fn inner() -> i32 { 42 } inner() } }"
)]
#[case::async_local("async fn outer() -> i32 { async fn inner() -> i32 { 42 } inner().await }")]
#[case::forward_zero_argument_call(
    "fn outer() -> i32 { val answer = inner(); fn inner() -> i32 { 42 } answer }"
)]
fn local_function_scope_and_callable_contracts(#[case] text: &str) {
    let source = SourceFile::new("locals.kgr", text);
    let result = analyze_with_standard(&source).unwrap();
    assert!(
        result.diagnostics().is_empty(),
        "{text}\n{:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    assert!(
        facts
            .lowered
            .module
            .headers
            .functions
            .iter()
            .any(|f| matches!(f.kind, FunctionKind::Local { .. }))
    );
    for function in &facts.lowered.module.headers.functions {
        assert!(
            facts.typed.body_is_valid(BodyOwner::Function(function.id)),
            "body was not checked successfully: {} in {text}",
            function.name
        );
    }
}

#[test]
fn function_types_default_to_unit_and_recover_a_missing_result_once() {
    let valid =
        "fn visit<T>(x: T) {} fn consume(f: fn(i32)) { f(1); } fn test() { consume(visit); }";
    let analysis = analyze_with_standard(&SourceFile::new("callback.kgr", valid)).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );

    let text = "fn consume(f: fn(i32) ->) -> i32 { f(1) }";
    let analysis = analyze_with_standard(&SourceFile::new("callback.kgr", text)).unwrap();
    let [error] = analysis.diagnostics() else {
        panic!("{:?}", analysis.diagnostics());
    };
    assert!(matches!(error.kind, DiagnosticKind::ExpectedType));
    assert_eq!(error.span.unwrap().start, text.find(") -> i32").unwrap());
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn named_function_values_require_a_concrete_specialization() {
    for (binding, code) in [
        ("val f = id;", "E0224"),
        ("val f: fn(bool) -> i32 = id::<i32>;", "E0218"),
    ] {
        let text = format!("fn id<T>(x: T) -> T {{ x }} fn test() {{ {binding} }}");
        let analysis = analyze_with_standard(&SourceFile::new("generic.kgr", text)).unwrap();
        let [error] = analysis.diagnostics() else {
            panic!("{:?}", analysis.diagnostics());
        };
        assert_eq!(error.kind.code(), code);
    }
}
