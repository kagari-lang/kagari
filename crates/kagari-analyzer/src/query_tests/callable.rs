use crate::file::FileQueries;
use crate::query_tests::{
    definition_path, fixture_module,
    native::{bindings_module, insert_bindings},
    project_packages, set_fixture,
};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::{expr::ExprKind, stmt::StmtKind};
use kagari_sema::db::SemanticDb;
use kagari_sema::{
    declarations::DeclarationId, semantic::signatures::FunctionImplementation,
    typeck::table::CallTarget,
};
use kagari_source::source_database::SourceDatabase;
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn closed_native_and_generic_script_calls_keep_exact_scalar_types() {
    let text = include_str!("../../tests/fixtures/native-generic-scalars.kgr");
    let mut sources = SourceDatabase::default();
    let provider = insert_bindings(&mut sources);
    let root = set_fixture(
        &mut sources,
        "numeric-bindings.kgr",
        fixture_module("pkg", &[]),
        text,
    );
    let snapshot = SemanticDb::default()
        .snapshot(
            project_packages(sources.snapshot(), &[("pkg", "demo", "demo")]),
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
    let mut seen = 0;
    for function in &facts.lowered.module.headers.functions {
        let expected = Ty::builtin(if function.name == "narrow" {
            BuiltinType::I8
        } else {
            BuiltinType::U64
        });
        let block = facts
            .lowered
            .module
            .block(facts.lowered.module.function_body(function.id).unwrap());
        for statement in block.statements() {
            let StmtKind::Expr(expression) = facts.lowered.module.stmt(statement).kind else {
                panic!("call statement");
            };
            let call = facts
                .typed
                .type_table()
                .call_resolution(expression)
                .unwrap();
            let CallTarget::SourceFunction(id) = &call.target else {
                panic!("checked imported declaration");
            };
            let imported = facts.imported_functions.target(id).unwrap();
            assert_eq!(*imported.declaration.module(), bindings_module());
            assert_eq!(imported.site.source_location().unwrap().file, provider);
            if imported.signature.name == "choose" {
                assert_eq!(
                    imported.signature.implementation,
                    FunctionImplementation::Script
                );
                assert_eq!(
                    call.type_arguments.as_slice(),
                    std::slice::from_ref(&expected)
                );
            } else {
                assert_eq!(
                    imported.signature.implementation,
                    FunctionImplementation::Native
                );
                assert!(imported.signature.generic_params.is_empty());
                assert!(call.type_arguments.is_empty());
            }
            let applied = call.signature.as_ref().unwrap();
            assert_eq!(applied.return_type, expected);
            assert!(applied.params.iter().all(|ty| *ty == expected));
            assert_eq!(
                facts.typed.type_table().expr_type(expression),
                Some(expected.clone())
            );
            assert_eq!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .call_signature_at(facts.lowered.module.expr_span(expression).start)
                    .unwrap()
                    .declaration,
                imported.site.id
            );
            seen += 1;
        }
    }
    assert_eq!(seen, 4);
}

#[test]
fn generic_inference_feeds_a_closed_native_call() {
    let text = include_str!("../../tests/fixtures/native-generic-inference.kgr");
    let mut sources = SourceDatabase::default();
    let provider = insert_bindings(&mut sources);
    let root = set_fixture(
        &mut sources,
        "callables.kgr",
        fixture_module("pkg", &[]),
        text,
    );
    let snapshot = SemanticDb::default()
        .snapshot(
            project_packages(sources.snapshot(), &[("pkg", "demo", "demo")]),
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
    let mut seen = Vec::new();
    for (id, expression) in facts.lowered.module.nodes.expressions() {
        let ExprKind::Call { callee, .. } = &expression.kind else {
            continue;
        };
        let name = match &facts.lowered.module.expr(*callee).kind {
            ExprKind::Name { path } => path
                .names(&facts.lowered.module.nodes)
                .terminal()
                .unwrap_or_default(),
            ExprKind::Field { name, .. } => name,
            _ => continue,
        };
        let expected = match name {
            "identity" | "bound" => FunctionImplementation::Script,
            "echo" => FunctionImplementation::Native,
            _ => continue,
        };
        let call = facts.typed.type_table().call_resolution(id).unwrap();
        let signature = match &call.target {
            CallTarget::Function(target) if name == "identity" => facts
                .typed
                .signatures()
                .functions()
                .iter()
                .find(|function| function.id == *target)
                .unwrap(),
            CallTarget::SourceFunction(target) if name != "identity" => {
                let imported = facts.imported_functions.target(target).unwrap();
                assert_eq!(imported.site.source_location().unwrap().file, provider);
                assert_eq!(*imported.declaration.module(), bindings_module());
                &imported.signature
            }
            other => panic!("{name} must retain its checked declaration target: {other:?}"),
        };
        assert_eq!(signature.implementation, expected, "{name}");
        let applied = call
            .signature
            .as_ref()
            .expect("retained callable application");
        assert_eq!(applied.return_type, Ty::builtin(BuiltinType::I32));
        let scalar = Ty::builtin(BuiltinType::I32);
        let expected_params = match name {
            "bound" => vec![scalar.clone(); 3],
            "identity" => vec![scalar.clone()],
            "echo" => vec![scalar],
            _ => unreachable!(),
        };
        assert_eq!(applied.params, expected_params, "{name}");
        let queried = FileQueries::new(analysis, &Default::default())
            .unwrap()
            .call_signature_at(facts.lowered.module.expr_span(*callee).start)
            .unwrap();
        assert_eq!(queried.result, Ty::builtin(BuiltinType::I32));
        assert_eq!(
            queried.parameters.len(),
            if name == "bound" { 3 } else { 1 }
        );
        assert!(
            queried
                .parameters
                .iter()
                .all(|(_, ty)| *ty == Ty::builtin(BuiltinType::I32))
        );
        if name == "echo" {
            assert!(call.type_arguments.is_empty());
        } else {
            assert_eq!(
                call.type_arguments,
                [Ty::builtin(BuiltinType::I32)],
                "{name}"
            );
        }
        assert_eq!(
            facts.typed.type_table().expr_type(id),
            Some(Ty::builtin(BuiltinType::I32))
        );
        seen.push(name);
    }
    seen.sort_unstable();
    assert_eq!(seen, ["bound", "echo", "identity"]);
}

#[test]
fn call_signature_queries_keep_declared_types_for_invalid_source_trait_and_host_calls() {
    let text = include_str!("../../tests/fixtures/native-signature-help.kgr");
    let mut sources = SourceDatabase::default();
    let root = set_fixture(
        &mut sources,
        "signature-help.kgr",
        fixture_module("pkg", &[]),
        text,
    );
    let demo = fixture_module("demo", &[]);
    set_fixture(
        &mut sources,
        "exports/demo.kgr",
        demo.clone(),
        include_str!("../../tests/fixtures/native-echo-input.kgr"),
    );
    let expected = definition_path(demo, &[(DefinitionKind::Function, "echo")]);
    let snapshot = SemanticDb::default()
        .snapshot(
            project_packages(sources.snapshot(), &[("pkg", "demo", "demo")]),
            &Default::default(),
        )
        .unwrap();
    let file = snapshot.module(root).unwrap();
    assert!(
        !file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let script = FileQueries::new(file, &Default::default())
        .unwrap()
        .call_signature_at(text.find("script(1)").unwrap())
        .unwrap();
    assert_eq!(
        script.parameters,
        [
            ("value".into(), Ty::builtin(BuiltinType::Bool)),
            ("count".into(), Ty::builtin(BuiltinType::I32))
        ]
    );
    assert_eq!(script.result, Ty::builtin(BuiltinType::Bool));
    let signature = FileQueries::new(file, &Default::default())
        .unwrap()
        .call_signature_at(text.find("demo::echo").unwrap())
        .unwrap();
    assert_eq!(signature.declaration, DeclarationId::Definition(expected));
    assert_eq!(
        signature.parameters,
        [("input".into(), Ty::builtin(BuiltinType::I32))]
    );
    assert_eq!(signature.result, Ty::builtin(BuiltinType::I32));
    let method = FileQueries::new(file, &Default::default())
        .unwrap()
        .call_signature_at(text.find("verify(1)").unwrap())
        .unwrap();
    assert_eq!(
        method.parameters,
        [("flag".into(), Ty::builtin(BuiltinType::Bool))]
    );
    assert_eq!(method.result, Ty::builtin(BuiltinType::I32));
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let mut checked = 0;
    for (site, expression) in facts.lowered.module.nodes.expressions() {
        let ExprKind::Call { callee, .. } = &expression.kind else {
            continue;
        };
        let Some(call) = facts.typed.type_table().call_resolution(site) else {
            continue;
        };
        let Some(applied) = &call.signature else {
            continue;
        };
        let queried = FileQueries::new(file, &Default::default())
            .unwrap()
            .call_signature_at(facts.lowered.module.expr_span(*callee).start)
            .unwrap();
        let parameters = applied.params[usize::from(call.receiver.is_some())..].to_vec();
        assert_eq!(
            parameters,
            queried
                .parameters
                .into_iter()
                .map(|(_, ty)| ty)
                .collect::<Vec<_>>()
        );
        assert_eq!(applied.return_type, queried.result);
        checked += 1;
    }
    assert_eq!(checked, 3);
}
