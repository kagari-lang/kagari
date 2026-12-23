use crate::tests::{analyze_with_foundation, analyze_with_standard};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::Ty};

#[test]
fn core_only_literals_use_the_selected_protocol_even_with_an_inherent_append() {
    let source = SourceFile::new(
        "core.kgr",
        include_str!("../../../../tests/fixtures/analysis/collection/core.kgr"),
    );
    let analysis = analyze_with_foundation(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let checked = analysis.into_codegen().unwrap();
    let table = &checked.typed.type_table;
    let module = &checked.lowered.module;
    for (text, receiver, constructor, insertion) in [
        ("Self::[]", "Dual<#0>", Protocol::CollectionLiteral, None),
        (
            "C::[item]",
            "#0",
            Protocol::CollectionLiteral,
            Some(Protocol::FromElements),
        ),
        ("C::[item; count]", "#0", Protocol::FromRepeat, None),
        (
            "Alias<i32>::[]",
            "Dual<i32>",
            Protocol::CollectionLiteral,
            None,
        ),
        (
            "Dual::[1]",
            "Dual<i32>",
            Protocol::CollectionLiteral,
            Some(Protocol::FromElements),
        ),
        (
            "Dual::[true: 2u64]",
            "Dual<u64>",
            Protocol::CollectionLiteral,
            Some(Protocol::FromEntries),
        ),
    ] {
        let (id, _) = module
            .nodes
            .expressions()
            .find(|(id, expr)| {
                let span = module.expr_span(*id);
                matches!(expr.kind, ExprKind::Collection { .. })
                    && &source.text()[span.start..span.end] == text
            })
            .unwrap_or_else(|| panic!("missing {text}"));
        let selected = table.collection(id).unwrap();
        assert_eq!(selected.receiver.display_name(), receiver, "{text}");
        assert_eq!(selected.constructor.declaration, constructor.definition());
        assert_eq!(
            selected.insertion.as_ref().map(|ty| &ty.declaration),
            insertion.map(Protocol::definition).as_ref()
        );
    }
}

#[test]
fn standard_literals_propagate_expected_outputs_before_defaulting() {
    let source = SourceFile::new(
        "standard.kgr",
        include_str!("../../../../tests/fixtures/analysis/collection/standard.kgr"),
    );
    let analysis = analyze_with_standard(&source).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let checked = analysis.into_codegen().unwrap();
    let table = &checked.typed.type_table;
    let mut types = Vec::new();
    for (id, expr) in checked.lowered.module.nodes.expressions() {
        if let ExprKind::Collection { operands, .. } = expr.kind {
            let literal = table.collection(id).unwrap();
            assert_eq!(table.expr_type(id).as_ref(), Some(&literal.receiver));
            if literal.constructor.declaration == Protocol::FromRepeat.definition() {
                let count = operands.get(1).unwrap();
                assert_eq!(table.expr_type(count), Some(Ty::builtin(BuiltinType::U64)));
            }
            if literal.receiver.display_name() == "Vec<List<i32>>" {
                let item = operands.get(0).unwrap();
                assert!(table.interface_coercion(item).is_some());
            }
            if literal.receiver.display_name() == "Rows<List<i32>>" {
                assert!(table.interface_coercion(operands.get(0).unwrap()).is_none());
                assert!(table.interface_coercion(operands.get(1).unwrap()).is_some());
            }
            types.push(literal.receiver.display_name());
        }
    }
    types.sort();
    assert_eq!(
        types,
        [
            "HashMap<String, Vec<i32>>",
            "HashMap<String, Vec<i64>>",
            "HashSet<i32>",
            "Rows<List<i32>>",
            "Vec<List<i32>>",
            "Vec<Option<Cell>>",
            "Vec<i32>",
            "Vec<i32>",
            "Vec<i32>",
            "Vec<i64>",
            "Vec<i64>",
            "VecDeque<bool>",
        ]
    );
}

#[test]
fn unresolved_arguments_cannot_be_guessed_from_a_header_or_dead_operands() {
    let headers =
        include_str!("../../../../tests/fixtures/analysis/collection/underconstrained.kgr");
    for literal in [
        "Bag::[1]",
        "Bag::[true: 1]",
        "Vec::[]",
        "Vec::[{ return 7; }, 1]",
    ] {
        let source = SourceFile::new(
            "underconstrained.kgr",
            format!("{headers}\nfn main() -> i32 {{ val items = {literal}; 0 }}"),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(
            analysis
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::CannotInferGenericArgument { .. })),
            "{literal}: {:?}",
            analysis.diagnostics()
        );
    }
}

#[test]
fn inferred_elements_cannot_supply_an_interface_conversion_target() {
    for (operands, branch) in [
        ("Vec::[view, Vec::[1]]", false),
        ("Vec<_>::[view, Vec::[1]]", false),
        ("Vec::[Vec::[1], view]", false),
        ("Vec::[if true { view } else { Vec::[1] }]", true),
    ] {
        let source = SourceFile::new(
            "targets.kgr",
            format!(
                "use std::collections::List; fn main() {{ val view: List<i32> = Vec::[0]; val xs = {operands}; }}"
            ),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(
            analysis.diagnostics().iter().any(|d| if branch {
                matches!(d.kind, DiagnosticKind::IfBranchTypeMismatch { .. })
            } else {
                matches!(d.kind, DiagnosticKind::ArgumentTypeMismatch { .. })
            }),
            "{operands}: {:?}",
            analysis.diagnostics()
        );
    }
}

#[test]
fn a_header_hint_never_substitutes_for_evidence_or_operand_checks() {
    for literal in [
        "HashMap<bool, i32>::[true: false]",
        "HashMap::[1.5: true]",
        "HashSet::[1; 2]",
        "Vec::[1; false]",
        "Vec<i32>::[{ return 7; }, missing]",
    ] {
        let source = SourceFile::new(
            "invalid.kgr",
            format!(
                "use std::collections::{{HashMap, HashSet}}; fn main() -> i32 {{ val x = {literal}; 0 }}"
            ),
        );
        let analysis = analyze_with_standard(&source).unwrap();
        assert!(
            analysis.diagnostics().iter().any(|d| match &d.kind {
                DiagnosticKind::ArgumentTypeMismatch { .. } => {
                    let span = d.span.unwrap();
                    &source.text()[span.start..span.end] == "false"
                }
                DiagnosticKind::GenericBoundNotSatisfied { .. } =>
                    literal.contains("1.5") || literal.starts_with("HashSet"),
                DiagnosticKind::UnknownName { name } => name == "missing",
                _ => false,
            }),
            "{literal}: {:?}",
            analysis.diagnostics()
        );
    }
}
