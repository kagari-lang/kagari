use super::*;
use crate::{
    db::SemanticDb,
    tests::{analyze_with_standard, common::definition, with_standard_sources},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{
    diagnostic::DiagnosticKind, presentation::DiagnosticSource, source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use std::sync::Arc;

#[test]
fn recovery_members_do_not_hide_independent_argument_mismatches() {
    let mut db = SemanticDb::default();
    let cancel = Default::default();
    for (actual, names, mismatch) in [
        ("(missing, true)", &["missing"][..], Some("true")),
        ("(missing, 2)", &["missing"], None),
        ("(true, missing)", &["missing"], Some("true")),
        ("(1, missing)", &["missing"], None),
        (
            "(missing, other_missing)",
            &["missing", "other_missing"],
            None,
        ),
        ("(missing, missing)", &["missing", "missing"], None),
        ("(true, false)", &[], Some("(true, false)")),
    ] {
        let source = Arc::new(SourceFile::new(
            "partial-conflict.kgr",
            format!("fn take(value: (i32, i32)) {{}} fn bad() {{ take({actual}); }}"),
        ));
        let inputs = with_standard_sources(SourceSnapshot::single_file(source.clone()));
        let view = db.snapshot(inputs, &cancel).unwrap();
        let analysis = view.module(source.id()).unwrap().analyze(&cancel).unwrap();
        let mut unknowns = Vec::new();
        let mut conflicts = Vec::new();
        for diagnostic in analysis.diagnostics() {
            let span = diagnostic.span.expect("authored expression");
            let text = &source.text()[span.start..span.end];
            match &diagnostic.kind {
                DiagnosticKind::UnknownName { name } => {
                    assert_eq!(text, name, "{actual}");
                    unknowns.push((span, text));
                }
                DiagnosticKind::ArgumentTypeMismatch { .. } => {
                    conflicts.push(text);
                    if text != actual {
                        let whole = diagnostic.related().unwrap();
                        assert_eq!(&source.text()[whole.start..whole.end], actual);
                        let record = view.diagnostic_record(source.id(), diagnostic, |_| {
                            DiagnosticSource::Editable
                        });
                        assert!(record.labels[0].message.contains("for the whole argument"));
                        assert_eq!(
                            record.labels[1].message,
                            "parameter `value` expects `(i32, i32)`"
                        );
                    }
                }
                _ => panic!("unexpected diagnostic for {actual}: {diagnostic:?}"),
            }
        }
        assert!(
            unknowns
                .windows(2)
                .all(|pair| pair[0].0.end <= pair[1].0.start),
            "{actual}"
        );
        assert!(
            unknowns
                .iter()
                .map(|(_, text)| *text)
                .eq(names.iter().copied()),
            "{actual}: {unknowns:?}"
        );
        assert_eq!(conflicts, mismatch.as_slice(), "{actual}");
        assert!(analysis.clone().into_codegen().is_err());
    }
}

#[test]
fn indexing_partial_composites_preserves_the_selected_member() {
    for (text, expected, invalid_index) in [
        (
            "fn bad() { (7, missing)[0]; }",
            Ty::builtin(BuiltinType::I32),
            false,
        ),
        (
            "fn bad(value: (i32, Missing)) { value[0]; }",
            Ty::builtin(BuiltinType::I32),
            false,
        ),
        (
            "fn bad(value: [(i32, Missing)]) { value[0][0]; }",
            Ty::builtin(BuiltinType::I32),
            false,
        ),
        (
            "fn bad(value: (i32, Missing)) { value[1]; }",
            Ty::error(),
            false,
        ),
        (
            "fn bad(value: (i32, Missing)) { value[2]; }",
            Ty::error(),
            true,
        ),
        (
            "fn bad(value: (i32, Missing)) { value[true]; }",
            Ty::error(),
            true,
        ),
        (
            "fn bad(value: std::collections::List<i32>) { value[true]; }",
            Ty::builtin(BuiltinType::I32),
            true,
        ),
        (
            "trait Reader: std::ops::Index<u64, Output = i32> {} fn bad(value: Reader) { value[true]; }",
            Ty::builtin(BuiltinType::I32),
            true,
        ),
    ] {
        let source = SourceFile::new("index-recovery.kgr", text);
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        let facts = analysis.facts();
        let ty = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter(|(_, expr)| matches!(expr.kind, ExprKind::Index { .. }))
            .max_by_key(|(id, _)| {
                let span = facts.lowered.module.expr_span(*id);
                span.end - span.start
            })
            .and_then(|(id, _)| facts.typed.type_table.expr_type(id));
        assert_eq!(ty, Some(expected), "{text}");
        assert_eq!(
            analysis
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::InvalidIndexTarget { .. })),
            invalid_index,
            "{text}"
        );
        assert!(analysis.into_codegen().is_err(), "{text}");
    }
}

#[test]
fn composite_annotations_retain_structure_without_authorizing_codegen() {
    for annotation in [
        "(i32, Missing)",
        "[Missing]",
        "HashMap<i32, Missing>",
        "Cell<Missing>",
    ] {
        for declaration in [
            format!("fn bad(value: {annotation}) {{}}"),
            format!("fn bad() -> {annotation} {{}}"),
            format!("struct Bad {{ val value: {annotation} }}"),
            format!("enum Bad {{ Value({annotation}) }}"),
            format!("fn bad() {{ val value: {annotation} = (); }}"),
            format!("const bad: {annotation} = ();"),
        ] {
            let text = format!(
                "use std::collections::HashMap; struct Cell<T> {{ val value: T }} {declaration} fn good() -> i32 {{ 7 }}"
            );
            let analysis = analyze_with_standard(&SourceFile::new("annotations.kgr", &text))
                .expect("installed declaration analysis");
            assert!(
                analysis.diagnostics().iter().any(|diagnostic| matches!(
                    &diagnostic.kind,
                    DiagnosticKind::UnknownType { type_name, .. }
                        | DiagnosticKind::UnknownTypeAnnotation { type_name }
                        | DiagnosticKind::UnknownConstType { type_name, .. }
                        if type_name.contains("Missing")
                )),
                "{declaration}: {:?}",
                analysis.diagnostics()
            );
            let facts = analysis.facts();
            let module = &facts.lowered.module;
            let table = &facts.typed.type_table;
            let (reference, _) = module
                .nodes
                .type_ref_sites()
                .find(|(_, span)| &text[span.start..span.end] == annotation)
                .expect("lowered annotation");
            let ty = &table.type_ref(reference).expect("recovered annotation").ty;
            assert!(ty.is_unresolved(), "{declaration}: {ty:?}");
            assert!(
                !matches!(ty.kind(), TyKind::Error | TyKind::Unknown),
                "{declaration}: {ty:?}"
            );
            let good_value = text.rfind('7').unwrap();
            let (literal, _) = module
                .nodes
                .expressions()
                .find(|(id, _)| {
                    let span = module.expr_span(*id);
                    span.start == good_value && span.end == good_value + 1
                })
                .expect("unrelated integer literal");
            assert_eq!(
                table.expr_type(literal),
                Some(Ty::builtin(BuiltinType::I32))
            );
            assert!(analysis.into_codegen().is_err(), "{declaration}");
        }
    }
}

#[test]
fn failed_call_inference_substitutes_error_without_leaking_callee_binders() {
    for argument in ["", "missing"] {
        let text = format!(
            "struct Cell<T> {{ val value: T }} fn wrap<T>(value: T) -> Cell<T> {{ Cell {{ value: value }} }} fn bad() {{ val cell = wrap({argument}); cell.value; }} fn good() -> i32 {{ 7 }}"
        );
        let source = SourceFile::new("recovery.kgr", text);
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(!analysis.diagnostics().is_empty());
        let facts = analysis.facts();
        let call = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expr)| matches!(expr.kind, ExprKind::Call { .. }).then_some(id))
            .unwrap();
        let TyKind::Struct(result) = facts.typed.type_table.expr_type(call).unwrap().into_kind()
        else {
            panic!("known nominal return type must survive inference failure");
        };
        assert_eq!(result.arguments, [Ty::error()]);
        let field = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expr)| matches!(expr.kind, ExprKind::Field { .. }).then_some(id))
            .unwrap();
        assert_eq!(facts.typed.type_table.expr_type(field), Some(Ty::error()));
        assert!(facts.typed.type_table.expr_field(field).is_some());
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn partial_call_inference_preserves_known_and_caller_owned_arguments() {
    let source = SourceFile::new(
        "partial.kgr",
        "fn pair<A, B>(a: A, b: B) -> (A, B) { (a, b) } fn bad<T>(value: T) { pair(value); } fn concrete() { pair(1); }",
    );
    let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
    let facts = analysis.facts();
    let calls: Vec<_> = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
        .map(|(id, _)| facts.typed.type_table.expr_type(id).unwrap())
        .collect();
    assert_eq!(calls.len(), 2);
    let TyKind::Tuple(arguments) = calls[0].kind() else {
        panic!("tuple result");
    };
    let TyKind::Parameter(parameter) = arguments[0].kind() else {
        panic!("caller binder");
    };
    assert_eq!(facts.declarations.binder_name(parameter), Some("T"));
    assert_eq!(arguments[1], Ty::error());
    assert_eq!(
        calls[1],
        Ty::tuple(vec![Ty::builtin(BuiltinType::I32), Ty::error()])
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn inference_uses_valid_members_of_partially_erroneous_arguments() {
    for source in [
        "fn identity<A, B>(value: (A, B)) -> (A, B) { value } fn bad() { identity((1, missing)); }",
        "struct Pair<A, B> { val first: A, val second: B } fn identity<A, B>(value: Pair<A, B>) -> Pair<A, B> { value } fn bad() { identity(Pair { first: 1, second: missing }); }",
        "struct Pair<A, B> { val first: A, val second: B } fn identity<A, B>(value: Pair<A, B>) -> Pair<A, B> { value } fn bad(value: Pair<i32, Missing>) { identity(value); }",
    ] {
        let source = SourceFile::new("partial-members.kgr", source);
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        let facts = analysis.facts();
        let result = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expr)| {
                matches!(expr.kind, ExprKind::Call { .. })
                    .then(|| facts.typed.type_table.expr_type(id))
                    .flatten()
            })
            .unwrap();
        let arguments = match result.into_kind() {
            TyKind::Tuple(arguments) => arguments,
            TyKind::Struct(ty) => ty.arguments,
            _ => panic!("known composite result"),
        };
        assert_eq!(arguments, [Ty::builtin(BuiltinType::I32), Ty::error()]);
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn incomplete_whole_type_does_not_poison_later_inference() {
    let source = SourceFile::new(
        "later-argument.kgr",
        "fn choose<T>(first: T, second: T) -> T { second } fn bad() { choose((1, missing), (2, true)); }",
    );
    let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
    let facts = analysis.facts();
    let result = facts
        .lowered
        .module
        .nodes
        .expressions()
        .find_map(|(id, expr)| {
            matches!(expr.kind, ExprKind::Call { .. })
                .then(|| facts.typed.type_table.expr_type(id))
                .flatten()
        });
    assert_eq!(
        result,
        Some(Ty::tuple(vec![
            Ty::builtin(BuiltinType::I32),
            Ty::builtin(BuiltinType::Bool)
        ]))
    );
    assert!(analysis.into_codegen().is_err());
}

#[test]
fn repeated_generic_arguments_merge_partial_types_without_hiding_conflicts() {
    for (arguments, conflict) in [
        ("(1, missing), (missing, true)", false),
        ("(missing, true), (1, missing)", false),
        ("(1, missing), (false, true)", true),
    ] {
        let source = SourceFile::new(
            "repeated.kgr",
            format!(
                "fn choose<T>(first: T, second: T) -> T {{ first }} fn bad() {{ choose({arguments}); }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        let facts = analysis.facts();
        let result = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expr)| {
                matches!(expr.kind, ExprKind::Call { .. })
                    .then(|| facts.typed.type_table.expr_type(id))
                    .flatten()
            });
        assert_eq!(
            result,
            Some(Ty::tuple(vec![
                Ty::builtin(BuiltinType::I32),
                Ty::builtin(BuiltinType::Bool)
            ]))
        );
        assert_eq!(
            analysis
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::ArgumentTypeMismatch { .. })),
            conflict
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn aggregate_bounds_are_checked_for_annotations_constructors_and_forwarded_parameters() {
    for text in [
        "use std::hash::{Hash};\nstruct Key<T: Eq + Hash> { val value: T } fn bad(x: Key<f32>) {}",
        "use std::hash::{Hash};\nstruct Key<T: Eq + Hash> { val value: T } fn bad() { Key { value: 1.5 }; }",
        "use std::hash::{Hash};\nenum Key<T: Eq + Hash> { Value(T) } fn bad() { Key::Value(1.5); }",
        "use std::hash::{Hash};\nstruct Key<T: Eq + Hash> { val value: T } fn bad<T>(value: T) { Key { value: value }; }",
    ] {
        let source = SourceFile::new("bounds.kgr", text);
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(
            analysis
                .diagnostics()
                .iter()
                .any(|d| d.kind.code() == "E0225"),
            "{text}: {:?}",
            analysis.diagnostics()
        );
        assert!(analysis.into_codegen().is_err());
    }
    let source = SourceFile::new(
        "bounds.kgr",
        "use std::collections::{HashSet};\nuse std::hash::{Hash};\nstruct Key<T: Eq + Hash> { val value: T } enum Items<T: Eq + Hash> { Values(HashSet<T>) } fn pass<T: Eq + Hash>(value: T) -> Key<T> { Key { value: value } }",
    );
    let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
}

#[test]
fn generic_templates_construct_and_project_distinct_instances() {
    let text = "struct Cell<T> { var value: T } enum Packet<T> { Data(T) } fn get<T>(cell: Cell<T>) -> T { cell.value } fn main() -> (i32, String, Packet<i32>) { val a = Cell { value: 7 }; val b = Cell { value: \"hello\" }; a.value = 8; (get(a), get(b), Packet::Data(a.value)) }";
    let source = SourceFile::new("generic.kgr", text);
    let result = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    let definitions = &facts.declarations;
    let cell = definition(definitions, &facts.lowered, DefinitionKind::Struct, "Cell");
    let packet = definition(definitions, &facts.lowered, DefinitionKind::Enum, "Packet");
    let structure = facts.aggregates.structure(&cell).unwrap();
    let enumeration = facts.aggregates.enumeration(&packet).unwrap();
    assert_eq!(structure.generic_params.len(), 1);
    assert_eq!(enumeration.generic_params.len(), 1);
    assert_ne!(structure.generic_params[0], enumeration.generic_params[0]);
    assert_eq!(
        structure.fields[0].ty,
        structure.generic_params[0].as_type()
    );
    assert_eq!(
        enumeration.variants[0].payload,
        [enumeration.generic_params[0].as_type()]
    );
    let instances = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter(|(_, expr)| matches!(expr.kind, ExprKind::StructInit { .. }))
        .map(|(id, _)| facts.typed.type_table.expr_type(id).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(instances.len(), 2);
    assert_ne!(instances[0], instances[1]);
    for (instance, expected) in instances
        .iter()
        .zip([BuiltinType::I32, BuiltinType::String])
    {
        let TyKind::Struct(instance) = instance.kind() else {
            panic!("struct instance");
        };
        assert_eq!(instance.arguments, [Ty::builtin(expected)]);
        assert_eq!(instance.declaration, structure.id);
    }
}

#[test]
fn generic_parameter_context_preserves_known_members_beside_uninferred_binders() {
    for (body, valid) in [
        ("take((Token::Empty, true));", true),
        ("take((Token<i32>::Empty, true));", true),
        ("take((Token<bool>::Empty, true));", false),
        ("unseeded(Token::Empty);", false),
        ("identity(HashMap::new());", false),
        ("identity(HashSet::new());", false),
    ] {
        let source = SourceFile::new(
            "partial-parameter-context.kgr",
            format!(
                "enum Token<T> {{ Empty }} fn take<T>(pair: (Token<i32>, T)) {{}} fn unseeded<T>(value: Token<T>) {{}} fn identity<T>(value: T) -> T {{ value }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid, "{body}");
    }
}

#[test]
fn constructor_fields_share_partial_argument_context_and_reject_unseeded_members() {
    for (body, valid) in [
        ("val item = Pair { pair: (Token::Empty, true) };", true),
        ("val item = Payload::Pair((Token::Empty, true));", true),
        (
            "val item = Pair { pair: (Token<bool>::Empty, true) };",
            false,
        ),
        (
            "val item = Payload::Pair((Token<bool>::Empty, true));",
            false,
        ),
        (
            "val item = Pair { pair: (Token::Empty, Token::Empty) };",
            false,
        ),
        (
            "val item = Pair { pair: (Token::Empty, HashMap::new()) };",
            false,
        ),
    ] {
        let source = SourceFile::new(
            "partial-field-context.kgr",
            format!(
                "enum Token<T> {{ Empty }} struct Pair<T> {{ val pair: (Token<i32>, T) }} enum Payload<T> {{ Pair((Token<i32>, T)) }} fn main() {{ {body} }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().is_empty(),
            valid,
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(analysis.into_codegen().is_ok(), valid, "{body}");
    }
}

#[test]
fn failed_generic_inference_retains_known_members_inside_each_type_argument() {
    for (declaration, initializer, nominal) in [
        (
            "fn identity<T>(value: T) -> T { value }",
            "identity((7, HashMap::new()))",
            false,
        ),
        (
            "struct Wrap<T> { val value: T }",
            "Wrap { value: (7, HashMap::new()) }",
            true,
        ),
        (
            "enum Wrap<T> { Value(T) }",
            "Wrap::Value((7, HashMap::new()))",
            true,
        ),
    ] {
        let source = SourceFile::new(
            "inference-recovery.kgr",
            format!(
                "use std::collections::HashMap; {declaration} fn broken() {{ val item = {initializer}; item; }} fn good() -> i32 {{ 42 }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
            diagnostic.kind,
            DiagnosticKind::CannotInferGenericArgument { .. }
        )));
        let facts = analysis.facts();
        let ty = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expression)| {
                matches!(&expression.kind, ExprKind::Name { path } if path.names(&facts.lowered.module.nodes).single_name() == Some("item"))
                    .then(|| facts.typed.type_table.expr_type(id))
                    .flatten()
            })
            .expect("local reference retains inferred type");
        let argument = if nominal {
            match ty.kind() {
                TyKind::Struct(ty) | TyKind::Enum(ty) => ty.arguments[0].clone(),
                _ => panic!("nominal type must survive inference failure"),
            }
        } else {
            ty
        };
        assert_eq!(
            argument,
            Ty::tuple(vec![
                Ty::builtin(BuiltinType::I32),
                Ty::structure(NominalTy {
                    declaration: facts
                        .declarations
                        .top_level(
                            &ModuleIdentity::new("kagari-std", ["collections", "hash", "map"])
                                .unwrap(),
                            DefinitionKind::Struct,
                            "HashMap",
                        )
                        .unwrap()
                        .clone(),
                    arguments: vec![Ty::error(), Ty::error()],
                    associated_types: Default::default()
                }),
            ]),
            "{initializer}"
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn constructor_mismatch_diagnostics_use_finalized_recovery_substitutions() {
    for (declaration, initializer) in [
        (
            "struct Pair<T> { val first: T, val second: T }",
            "Pair { first: (1, HashMap::new()), second: (true, HashMap::new()) }",
        ),
        (
            "enum Pair<T> { Values(T, T) }",
            "Pair::Values((1, HashMap::new()), (true, HashMap::new()))",
        ),
    ] {
        let source = SourceFile::new(
            "finalized-constructor.kgr",
            format!(
                "use std::collections::HashMap; {declaration} fn bad() {{ val pair = {initializer}; }}"
            ),
        );
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        let mismatch = analysis
            .diagnostics()
            .iter()
            .find_map(|diagnostic| match &diagnostic.kind {
                DiagnosticKind::AssignmentTypeMismatch { expected, .. }
                | DiagnosticKind::ArgumentTypeMismatch { expected, .. } => Some(expected),
                _ => None,
            })
            .expect("known i32/bool conflict survives recovery");
        assert_eq!(mismatch, "(i32, HashMap<_, _>)", "{initializer}");
        assert!(analysis.into_codegen().is_err());
    }
}
