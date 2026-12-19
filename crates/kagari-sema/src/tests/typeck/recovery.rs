use super::*;
use crate::tests::analyze_with_standard;
use crate::typeck::scalar::ScalarValue;
use kagari_types::{
    scalar::IntegerType,
    ty::{Ty, TyKind},
};

#[test]
fn late_result_constraint_resolves_a_long_chain_of_annotation_holes() {
    let mut text = String::from("fn chain() -> u8 { val x0: _ = 1;\n");
    for i in 1..=256 {
        text.push_str(&format!("val x{i}: _ = x{};\n", i - 1));
    }
    text.push_str("x256 }");
    let file = SourceFile::new("chain.kgr", text);
    let result = analyze_with_standard(&file).unwrap();
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics().first()
    );
    let facts = result.facts();
    let module = &facts.lowered.module;
    let tail = module
        .block(
            module
                .function_body(module.headers.functions[0].id)
                .unwrap(),
        )
        .tail_expr()
        .unwrap();
    assert_eq!(
        facts.typed.type_table.expr_type(tail),
        Some(Ty::builtin(BuiltinType::U8))
    );
}

#[test]
fn unresolved_body_holes_preserve_neighbor_facts_without_leaking_variables() {
    let source = SourceFile::new(
        "holes.kgr",
        "use std::collections::{List};\nfn bad() { val partial: (i32, List<_>) = (42, Vec::from([])); partial } fn good() -> u8 { 42 }",
    );
    let result = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(!result.diagnostics().is_empty());
    let facts = result.facts();
    let good = facts
        .lowered
        .module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "good")
        .unwrap();
    assert_eq!(
        facts.typed.type_table.expr_type(
            facts
                .lowered
                .module
                .block(facts.lowered.module.function_body(good.id).unwrap())
                .tail_expr()
                .unwrap()
        ),
        Some(Ty::builtin(BuiltinType::U8))
    );
    let mut retained_tuple = false;
    for (id, _) in facts.lowered.module.nodes.expressions() {
        if let Some(ty) = facts.typed.type_table.expr_type(id) {
            ty.substitute_once(|member| {
                assert!(!matches!((member).kind(), TyKind::Infer(_)), "{ty:?}");
                None
            });
            if let TyKind::Tuple(members) = ty.kind() {
                retained_tuple |= members.first() == Some(&Ty::builtin(BuiltinType::I32));
            }
        }
    }
    assert!(retained_tuple);
    assert!(result.into_codegen().is_err());
}

#[test]
fn const_arithmetic_failures_preserve_other_semantic_facts() {
    for (expression, reason) in [
        ("2147483647 + 1", "integer overflow"),
        ("(-2147483647 - 1) - 1", "integer overflow"),
        ("50000 * 50000", "integer overflow"),
        ("-(-2147483647 - 1)", "integer overflow"),
        ("(-2147483647 - 1) / -1", "integer overflow"),
        ("1 / 0", "integer division by zero"),
        ("(2147483647 + 1) - 1", "integer overflow"),
    ] {
        let source = SourceFile::new(
            "const.kgr",
            format!(
                "const BAD: i32 = {expression}; const GOOD: i32 = 6 * 7; fn good() -> i32 {{ GOOD }}"
            ),
        );
        let result = analyze_with_standard(&source).expect("installed declaration analysis");
        let diagnostic = result.diagnostics().iter().find(|diagnostic| matches!(
            &diagnostic.kind, DiagnosticKind::InvalidConstInitializer { const_name, reason: actual }
                if const_name == "BAD" && actual == reason
        )).unwrap_or_else(|| panic!("{expression}: {:?}", result.diagnostics()));
        let span = diagnostic.span.unwrap();
        assert!(span.start >= "const BAD: i32 = ".len());
        assert!(span.end <= "const BAD: i32 = ".len() + expression.len());
        let facts = result.facts();
        assert_eq!(facts.typed.const_values.len(), 1);
        assert_eq!(
            facts.typed.const_values.values().next(),
            Some(&ScalarValue::integer(42, IntegerType::I32).unwrap())
        );
        assert_eq!(
            facts.typed.signatures.functions()[0].return_type,
            Ty::builtin(BuiltinType::I32)
        );
        assert!(result.into_codegen().is_err());
    }
}

#[test]
fn invalid_literals_and_patterns_retain_neighbor_types() {
    for source in [
        "fn bad() -> i32 { 2147483648 }",
        "fn bad() -> i32 { -2147483649 }",
        "fn bad() -> i32 { 99999999999999999999999999999999999999999 }",
        "fn bad() -> f32 { 99999999999999999999999999999999999999999.0 }",
        "fn bad() -> i32 { match 1 { 2147483648 => 1, _ => 2 } }",
        "const BAD: i32 = 2147483648;",
    ] {
        let source = SourceFile::new("literal.kgr", format!("{source} fn good() -> i32 {{ 42 }}"));
        let result = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(
            result
                .diagnostics()
                .iter()
                .any(|diagnostic| matches!(diagnostic.kind, DiagnosticKind::InvalidLiteral { .. })),
            "{:?}",
            result.diagnostics()
        );
        assert_eq!(
            result
                .facts()
                .typed
                .signatures
                .functions()
                .iter()
                .find(|function| function.name == "good")
                .unwrap()
                .return_type,
            Ty::builtin(BuiltinType::I32)
        );
        assert!(result.into_codegen().is_err());
    }
    let source = SourceFile::new(
        "literal.kgr",
        "fn main() -> i32 { match true { 1 => 1, _ => 2 } }",
    );
    let result = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(
        result.diagnostics().iter().any(|diagnostic| matches!(
            diagnostic.kind,
            DiagnosticKind::PatternTypeMismatch { .. }
        ))
    );
    assert!(result.into_codegen().is_err());
}

#[test]
fn const_type_mismatch_is_rejected_before_codegen() {
    let source = SourceFile::new(
        "const.kgr",
        "const BAD: i32 = true; fn main() -> i32 { BAD }",
    );
    let result = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(result.diagnostics().iter().any(|diagnostic| matches!(
        &diagnostic.kind, DiagnosticKind::InvalidConstInitializer { reason, .. }
            if reason == "expected `i32`, found `bool`"
    )));
    assert!(result.into_codegen().is_err());
}

#[test]
fn wide_const_dependencies_keep_values_and_error_owners_by_declaration_slot() {
    let mut text = String::new();
    for index in 0..2_000 {
        text.push_str(&format!("const C{index}: i32 = BASE + {index}; "));
    }
    text.push_str("const BASE: i32 = 42; const BAD: i32 = BASE / 0; fn good() -> i32 { C1999 }");
    let result = analyze_with_standard(&SourceFile::new("wide-const.kgr", text.clone()))
        .expect("installed declaration analysis");
    let facts = result.facts();
    assert_eq!(facts.typed.const_values.len(), 2_001);
    for (index, item) in facts
        .lowered
        .module
        .headers
        .consts
        .iter()
        .take(2_000)
        .enumerate()
    {
        assert_eq!(
            facts.typed.const_values.get(&item.id),
            Some(&ScalarValue::integer(42 + index as i128, IntegerType::I32).unwrap())
        );
    }
    assert_eq!(result.diagnostics().len(), 1);
    let diagnostic = &result.diagnostics()[0];
    assert!(
        matches!(&diagnostic.kind, DiagnosticKind::InvalidConstInitializer { const_name, reason } if const_name == "BAD" && reason == "integer division by zero")
    );
    let span = diagnostic.span.unwrap();
    assert_eq!(&text[span.start..span.end], "BASE / 0");
    assert!(result.into_codegen().is_err());
}

#[test]
fn forward_const_annotations_preserve_cycle_and_initializer_errors() {
    for (text, expected) in [
        ("const A: i32 = B; const B: i32 = A;", "E0214"),
        ("const A: i32 = B; const B: i32 = true;", "E0212"),
    ] {
        let result = analyze_with_standard(&SourceFile::new("const-errors.kgr", text))
            .expect("installed declaration analysis");
        assert!(
            result
                .diagnostics()
                .iter()
                .any(|d| d.kind.code() == expected),
            "{:?}",
            result.diagnostics()
        );
        assert!(
            !result
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::InvalidValueTarget { .. }))
        );
        assert!(result.into_codegen().is_err());
    }
}
