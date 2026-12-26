use crate::db::SemanticDb;
use crate::tests::{
    analyze_with_standard, authored_sources, with_foundation_sources, with_standard_sources,
};
use crate::{semantic::signatures::FunctionImplementation, typeck::table::CallTarget};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn call_type_arguments_reject_top_level_associated_bindings() {
    for text in [
        "fn identity<T>(value: T) -> T { value } fn main() -> i32 { identity::<i32, Item = DoesNotExist>(42) }",
        "fn main() -> i32 { fn identity<T>(value: T) -> T { value } identity::<Item = i32, i32>(42) }",
        "struct Relay {} impl Relay { fn identity<T>(self, value: T) -> T { value } } fn main() -> i32 { Relay {}.identity::<i32, Item = i32>(42) }",
    ] {
        let source = SourceFile::new("named-call-arguments.kgr", text);
        let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
        let diagnostic = analysis
            .diagnostics()
            .iter()
            .find(|diagnostic| {
                matches!(
                    diagnostic.kind,
                    DiagnosticKind::UnsupportedSyntax {
                        feature: "associated type bindings in call arguments"
                    }
                )
            })
            .unwrap_or_else(|| panic!("{text}: {:?}", analysis.diagnostics()));
        let span = diagnostic.span.expect("written binding site");
        assert_eq!(&text[span.start..span.end], "Item");
        assert!(analysis.into_codegen().is_err(), "{text}");
    }
}

#[test]
fn call_type_arguments_keep_nested_associated_bindings() {
    let source = SourceFile::new(
        "nested-call-arguments.kgr",
        include_str!("../../../tests/fixtures/analysis/nested_call_arguments.kgr"),
    );
    let analysis = analyze_with_standard(&source).expect("installed declaration analysis");
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let module = &facts.lowered.module;
    let call = module
        .nodes
        .expressions()
        .find_map(|(id, expr)| {
            let ExprKind::Call { callee, .. } = &expr.kind else {
                return None;
            };
            matches!(&module.expr(*callee).kind, ExprKind::Name { path }
            if path.names(&module.nodes).single_name() == Some("identity"))
            .then(|| facts.typed.type_table.call_resolution(id).unwrap())
        })
        .unwrap();
    let [argument] = call.type_arguments.as_slice() else {
        panic!("expected one explicit type argument: {call:?}");
    };
    let TyKind::Trait(interface) = argument.kind() else {
        panic!("expected an Iterator interface, got {argument:?}");
    };
    assert_eq!(interface.declaration.name(), Some("Iterator"));
    let outputs = interface
        .associated_types
        .values()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(outputs, [Ty::builtin(BuiltinType::I32)]);
    assert!(analysis.into_codegen().is_ok());
}

#[test]
fn async_callable_typing_contract() {
    let text = include_str!("../../../tests/fixtures/analysis/async_types.kgr");
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("async-types.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut database = SemanticDb::default();
    let snapshot = database
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let analysis = snapshot.module(root).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        analysis.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let nested = facts
        .typed
        .signatures
        .functions()
        .iter()
        .find(|f| f.name == "nested")
        .unwrap();
    let TyKind::NativeObject(outer) = nested.return_type.kind() else {
        panic!("cold Future");
    };
    let TyKind::NativeObject(inner) = outer.arguments[0].kind() else {
        panic!("nested Future");
    };
    assert_eq!(outer.declaration, inner.declaration);
    assert_eq!(inner.arguments, [Ty::builtin(BuiltinType::I32)]);

    sources.set("async-types.kgr", "struct Future<T> { val value: T } async fn value() -> i32 { 1 } fn get() -> core::future::Future<i32> { value() }".into(), SourceLayer::Base).unwrap();
    let snapshot = database
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    assert!(
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );

    // Reusing a body edit must retain the factory signature; removing the
    // modifier must invalidate it even when the completed body is unchanged.
    for (text, valid) in [
        (
            "async fn value() -> i32 { 1 } fn get() -> Future<i32> { value() }",
            true,
        ),
        (
            "async fn value() -> i32 { 2 } fn get() -> Future<i32> { value() }",
            true,
        ),
        (
            "fn value() -> i32 { 2 } fn get() -> Future<i32> { value() }",
            false,
        ),
    ] {
        sources
            .set("async-types.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let snapshot = database
            .snapshot(
                with_standard_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let analysis = snapshot.module(root).unwrap();
        assert_eq!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            valid,
            "{:?}",
            analysis.analyze(&Default::default()).unwrap().diagnostics()
        );
        let facts = analysis.analyze(&Default::default()).unwrap().facts();
        let call = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expr)| matches!(expr.kind, ExprKind::Call { .. }).then_some(id))
            .unwrap();
        let signature = facts
            .typed
            .type_table
            .call_resolution(call)
            .unwrap()
            .signature
            .unwrap();
        if valid {
            let TyKind::NativeObject(future) = signature.return_type.kind() else {
                panic!("expected a Future: {:?}", signature.return_type);
            };
            assert_eq!(future.declaration, outer.declaration);
            assert_eq!(future.arguments, [Ty::builtin(BuiltinType::I32)]);
        } else {
            assert_eq!(signature.return_type, Ty::builtin(BuiltinType::I32));
        }
    }

    for (text, code) in [
        (
            "fn bad() { loop { val pending = async { break; }; } }",
            "E0312",
        ),
        (
            "fn bad() { loop { val pending = async { continue; }; } }",
            "E0313",
        ),
        (
            "fn bad() { val pending = async { val inner = || async { 1 }.await; }; }",
            "E0302",
        ),
        ("fn bad() -> i32 { async { 42 }.await }", "E0302"),
        (
            "fn bad() -> Future<i32> { async { return true; } }",
            "E0229",
        ),
        (
            "async fn value() -> i32 { 1 } fn bad() -> i32 { value().await }",
            "E0302",
        ),
        (
            "async fn value() -> i32 { 1 } async fn bad(items: Vec<i32>) { items.retain(|x| value().await == x); }",
            "E0302",
        ),
        ("async fn bad() -> i32 { 1.await }", "E0303"),
        (
            "fn value() -> i32 { 1 } fn bad(scope: TaskScope) { scope.spawn(value()); }",
            "E0204",
        ),
        ("fn bad(scope: TaskScope) { scope.spawn(|| {}); }", "E0204"),
        ("trait Bad { async fn value() -> i32; }", "E0061"),
    ] {
        sources
            .set("async-types.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let snapshot = database
            .snapshot(
                with_standard_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let analysis = snapshot.module(root).unwrap();
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.kind.code() == code),
            "{text}: {:?}",
            analysis.analyze(&Default::default()).unwrap().diagnostics()
        );
    }
}

#[test]
fn script_generic_bounds_and_native_authority_do_not_depend_on_visibility() {
    for (text, check_bound) in [
        (
            include_str!("../../../tests/fixtures/native/call_bounds_client.kgr"),
            true,
        ),
        (
            include_str!("../../../tests/fixtures/native/unknown_binding_attribute.kgr"),
            false,
        ),
    ] {
        let mut sources = SourceDatabase::default();
        let inputs = authored_sources(
            &mut sources,
            [
                (
                    "demo",
                    "bindings",
                    include_str!("../../../tests/fixtures/native/call_bounds_provider.kgr"),
                ),
                ("app", "root", text),
            ],
            &[("app", "demo", "demo")],
        );
        let root = inputs
            .files()
            .find(|file| file.module_identity().package().as_str() == "app")
            .unwrap()
            .id();
        let snapshot = SemanticDb::default()
            .snapshot(with_foundation_sources(inputs), &Default::default())
            .unwrap();
        let analysis = snapshot.module(root).unwrap();
        let diagnostics = analysis.analyze(&Default::default()).unwrap().diagnostics();
        if check_bound {
            assert!(
                diagnostics.iter().any(|diagnostic| matches!(
                    diagnostic.kind,
                    DiagnosticKind::GenericBoundNotSatisfied { .. }
                )),
                "{diagnostics:?}"
            );
        } else {
            let unknown = diagnostics
                .iter()
                .filter(|diagnostic| {
                    matches!(
                        &diagnostic.kind,
                        DiagnosticKind::UnknownAttribute { name } if name == "uninstalled"
                    )
                })
                .collect::<Vec<_>>();
            let [diagnostic] = unknown.as_slice() else {
                panic!("one unknown binding attribute expected: {diagnostics:?}");
            };
            let span = diagnostic.span.expect("authored attribute range");
            assert_eq!(&text[span.start..span.end], "#[uninstalled(fake)]");
            assert!(
                analysis
                    .analyze(&Default::default())
                    .unwrap()
                    .facts()
                    .typed
                    .signatures
                    .functions()
                    .iter()
                    .all(|function| function.implementation == FunctionImplementation::Script)
            );
        }
    }
}

#[test]
fn inherent_method_selection_checks_receiver_owner_before_same_named_members() {
    let text = "struct First {} struct Second {} impl First { fn read(self)->i32 { 1 } } impl Second { fn read(self)->bool { true } } fn main()->i32 { First {}.read() }";
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("method-owners.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let analysis = snapshot.module(root).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        analysis.analyze(&Default::default()).unwrap().diagnostics()
    );
    let authoring_facts = analysis.analyze(&Default::default()).unwrap().clone();
    let facts = authoring_facts.facts();
    let (id, _) = facts
        .lowered
        .module
        .nodes
        .expressions()
        .find(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
        .unwrap();
    let CallTarget::Function(target) = facts.typed.type_table.call_resolution(id).unwrap().target
    else {
        panic!("local method")
    };
    let function = facts
        .typed
        .signatures
        .functions()
        .iter()
        .find(|function| function.id == target)
        .unwrap();
    assert_eq!(function.implementation, FunctionImplementation::Script);
    assert_eq!(function.return_type, Ty::builtin(BuiltinType::I32));
}

#[test]
fn calls_preserve_parameter_contracts_through_coercion_and_divergence() {
    let text = include_str!("../../../tests/fixtures/analysis/applied_call_contracts.kgr");
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("applied-contracts.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let analysis = snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    let facts = analysis.facts();
    let mut seen = Vec::new();
    for (site, expression) in facts.lowered.module.nodes.expressions() {
        let ExprKind::Call { callee, args, .. } = &expression.kind else {
            continue;
        };
        let ExprKind::Name { path } = &facts.lowered.module.expr(*callee).kind else {
            continue;
        };
        let Some(name @ ("read" | "consume" | "callback")) =
            path.names(&facts.lowered.module.nodes).single_name()
        else {
            continue;
        };
        let table = &facts.typed.type_table;
        let call = table.call_resolution(site).unwrap();
        seen.push(name);
        if name == "consume" {
            // stop() prevents entry. Only the selected declaration supplies
            // the contract, with no executable application for this call.
            let CallTarget::Function(target) = call.target else {
                panic!("expected the selected consume function");
            };
            let function = facts.typed.signatures.function(target).unwrap();
            assert_eq!(function.name, name);
            assert_eq!(function.params.len(), 1);
            assert_eq!(function.params[0].ty, Ty::builtin(BuiltinType::I32));
            assert_eq!(function.return_type, Ty::builtin(BuiltinType::I32));
            assert!(call.signature.is_none());
            let argument = args.get(0).unwrap();
            let stop = table.call_resolution(argument).unwrap().signature.unwrap();
            assert!(stop.params.is_empty());
            assert!(stop.return_type.is_never());
            assert!(table.expr_type(argument).unwrap().is_never());
            assert!(table.expr_type(site).unwrap().is_never());
            continue;
        }
        let signature = call.signature.unwrap();
        assert_eq!(signature.params.len(), 1);
        if name == "read" {
            assert!(
                matches!(signature.params[0].kind(), TyKind::Trait(interface)
                if interface.arguments == [Ty::builtin(BuiltinType::I32)])
            );
            let coercion = table.interface_coercion(args.get(0).unwrap()).unwrap();
            assert_eq!(
                signature.params[0],
                Ty::interface(coercion.interface_type.clone())
            );
        } else {
            assert_eq!(signature.params, [Ty::builtin(BuiltinType::I32)]);
        }
        assert_eq!(
            signature.return_type,
            Ty::builtin(if name == "callback" {
                BuiltinType::Bool
            } else {
                BuiltinType::I32
            })
        );
    }
    seen.sort_unstable();
    assert_eq!(seen, ["callback", "consume", "read"]);
}

#[test]
fn lexical_values_preserve_associated_native_and_script_type_owners() {
    for (owner, call, output) in [
        ("Vec", "Vec::new()", "Vec<i32>"),
        ("String", "String::from(\"value\")", "String"),
        ("Item", "Item::make()", "Item"),
    ] {
        let text = format!(
            "struct Item {{}} impl Item {{ pub fn make() -> Item {{ Item {{}} }} }} fn make({owner}: i32) -> {output} {{ {call} }}"
        );
        let analysis = analyze_with_standard(&SourceFile::new("shadow-owners.kgr", text))
            .expect("installed declaration analysis");
        assert!(
            analysis.diagnostics().is_empty(),
            "{owner}: {:?}",
            analysis.diagnostics()
        );
        assert!(analysis.clone().into_codegen().is_ok(), "{owner}");
        let facts = analysis.facts();
        let (id, _) = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find(|(_, expression)| matches!(expression.kind, ExprKind::Call { .. }))
            .unwrap();
        assert!(
            facts.typed.type_table.call_resolution(id).is_some(),
            "{owner}"
        );
    }
}
