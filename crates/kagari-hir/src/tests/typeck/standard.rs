use super::*;
use crate::{analyze_source, typeck::table::CallTarget};
use kagari_source::source::SourceFile;

#[test]
fn checks_standard_numeric_surface() {
    let source = SourceFile::new(
        "test.kg",
        r#"
fn signed(value: i16) -> i16 { -value }
fn unsigned(lhs: u64, rhs: u64) -> u64 { lhs + rhs }
fn float(lhs: f64, rhs: f64) -> bool { lhs < rhs }
"#,
    );
    analyze_source(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect("standard numeric types should check");

    let source = SourceFile::new("test.kg", "fn bad(value: u32) -> u32 { -value }");
    let diagnostics = analyze_source(&source)
        .expect("installed declaration analysis")
        .into_checked()
        .expect_err("unsigned negation should reject");
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.kind
            == DiagnosticKind::UnaryOperandTypeMismatch {
                operator: "-",
                expected: "numeric".to_string(),
                found: "u32".to_string(),
            }
    }));
}

#[test]
fn print_requires_a_declaration_and_resolves_to_a_script_function() {
    let missing = SourceFile::new(
        "implicit-print.kgr",
        include_str!("../../../tests/fixtures/typeck/implicit-print.kgr"),
    );
    let diagnostics = analyze_source(&missing)
        .unwrap()
        .into_checked()
        .expect_err("print is not supplied by the prelude");
    assert!(diagnostics.iter().any(|diagnostic| {
        matches!(&diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "print")
    }));

    let defined = SourceFile::new(
        "user-print.kgr",
        include_str!("../../../tests/fixtures/typeck/user-print.kgr"),
    );
    let analyzed = analyze_source(&defined)
        .unwrap()
        .into_checked()
        .expect("user-defined print should use its own signature");
    let module = &analyzed.lowered.module;
    let print = module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "print")
        .unwrap();
    let (call, _) = module
        .nodes
        .expressions()
        .find(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
        .unwrap();
    assert_eq!(
        analyzed
            .typed
            .type_table()
            .call_resolution(call)
            .unwrap()
            .target,
        CallTarget::Function(print.id),
    );
}
