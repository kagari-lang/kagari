use crate::{
    db::{ProjectView, SemanticDb},
    resolver::resolved::ResolvedName,
    tests::{authored_sources, with_foundation_sources, with_standard_sources},
    typeck::table::CallTarget,
};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{
    diagnostic::DiagnosticKind, identity::FileId, source_database::SourceDatabase,
};
use kagari_types::{
    language::{Protocol, binding},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn analyze(text: &str, standard: bool) -> (ProjectView, FileId) {
    let inputs = authored_sources(
        &mut SourceDatabase::default(),
        [
            (
                "host",
                "",
                include_str!("../../../tests/fixtures/analysis/external/host_provider.kgr"),
            ),
            ("app", "main", text),
        ],
        &[("app", "host", "host")],
    );
    let root = inputs
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let inputs = if standard {
        with_standard_sources(inputs)
    } else {
        with_foundation_sources(inputs)
    };
    (
        SemanticDb::default()
            .snapshot(inputs, &Default::default())
            .unwrap(),
        root,
    )
}

#[test]
fn host_and_opaque_receivers_keep_distinct_protocol_and_identity_rules() {
    let cancel = Default::default();
    let client = include_str!("../../../tests/fixtures/native/host_protocol_identity.kgr");
    for (provider, host) in [
        (
            include_str!("../../../tests/fixtures/native/host_protocol_opaque.kgr"),
            false,
        ),
        (
            include_str!("../../../tests/fixtures/native/host_protocol_host.kgr"),
            true,
        ),
    ] {
        let sources = authored_sources(
            &mut SourceDatabase::default(),
            [("game", "api", provider), ("game", "compat", client)],
            &[],
        );
        let root = sources
            .files()
            .find(|file| file.module_identity().path_eq(&["compat"]))
            .unwrap()
            .id();
        let snapshot = SemanticDb::default()
            .snapshot(with_foundation_sources(sources), &cancel)
            .unwrap();
        let file = snapshot.module(root).unwrap();
        let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
        if host {
            assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
            assert!(diagnostics.iter().any(|d| matches!(
                &d.kind,
                DiagnosticKind::InvalidTraitImpl { trait_name, type_name, reason }
                if trait_name == "PartialEq" && type_name == "Player"
                    && reason == "this language protocol does not support Host receivers"
            )));
            assert!(diagnostics.iter().any(|d| matches!(
                &d.kind,
                DiagnosticKind::BinaryOperandTypeMismatch { operator: "===", lhs, rhs, .. }
                if lhs == "Player" && rhs == "Player"
            )));
            assert!(snapshot.check_program(root, &cancel).is_err());
        } else {
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
            snapshot.check_program(root, &cancel).unwrap();
            let facts = file.analyze(&Default::default()).unwrap().facts();
            let header = facts
                .declarations
                .impl_identity(facts.lowered.module.headers.impls[0].id)
                .unwrap();
            let implementation = facts.aggregates.implementation_signature(header).unwrap();
            assert!(matches!(
                (implementation.for_type).kind(),
                TyKind::NativeObject(_)
            ));
            assert_eq!(
                Some(implementation.trait_type.declaration.clone()),
                Some(Protocol::PartialEq.definition())
            );
        }
    }
}

#[test]
fn source_host_async_closure_retains_capture_and_await_types() {
    let cancel = Default::default();
    let (snapshot, root) = analyze(
        include_str!("../../../tests/fixtures/analysis/external/host_async.kgr"),
        false,
    );
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    snapshot.check_program(root, &cancel).unwrap();

    let facts = file.analyze(&Default::default()).unwrap().facts();
    let factory = facts
        .typed
        .signatures()
        .functions()
        .iter()
        .find(|f| f.name == "combined_hp")
        .unwrap();
    assert!(matches!((factory.params[0].ty).kind(), TyKind::Host(_)));
    let TyKind::NativeObject(future) = factory.return_type.kind() else {
        panic!("expected a cold Future")
    };
    let i32_ty = Ty::builtin(BuiltinType::I32);
    assert_eq!(
        Some(future.declaration.clone()),
        file.declarations()
            .canonical_source_name(&binding::future_declaration())
            .cloned()
    );
    assert_eq!(future.arguments, [Ty::builtin(BuiltinType::I32)]);
    let nodes = &facts.lowered.module.nodes;
    let types = facts.typed.type_table();
    let (closure, _) = nodes
        .expressions()
        .find(|(_, expr)| matches!(expr.kind, ExprKind::Closure { is_async: true, .. }))
        .unwrap();
    assert_eq!(
        facts.names.closure_captures(closure),
        &[ResolvedName::Param(factory.params[0].id)]
    );
    assert_eq!(
        types.expr_type(closure),
        Some(Ty::new(TyKind::Function {
            params: vec![factory.params[1].ty.clone()],
            result: Box::new(factory.return_type.clone()),
        }))
    );
    let awaits: Vec<_> = nodes
        .expressions()
        .filter_map(|(id, expr)| match expr.kind {
            ExprKind::Await { expr } => Some((types.expr_type(expr), types.expr_type(id))),
            _ => None,
        })
        .collect();
    assert_eq!(
        awaits,
        vec![(Some(factory.return_type.clone()), Some(i32_ty)); 2]
    );
}

#[test]
fn host_array_fields_distinguish_builtin_subscripts_from_explicit_index_calls() {
    let (snapshot, root) = analyze(
        include_str!("../../../tests/fixtures/analysis/external/host_client.kgr"),
        true,
    );
    let file = snapshot.module(root).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    snapshot.check_program(root, &Default::default()).unwrap();
    let nodes = &facts.lowered.module.nodes;
    let (site, receiver, index) = nodes
        .expressions()
        .find_map(|(id, expr)| match expr.kind {
            ExprKind::Index { receiver, index } => Some((id, receiver, index)),
            _ => None,
        })
        .unwrap();
    let types = facts.typed.type_table();
    let scores = types.expr_field(receiver).unwrap();
    assert_eq!(scores.name().expect("named declaration"), "scores");
    assert_eq!(types.expr_type(index), Some(Ty::builtin(BuiltinType::U64)));
    assert_eq!(types.expr_type(site), Some(Ty::builtin(BuiltinType::I32)));
    assert!(types.call_resolution(site).is_none());
    let (method, _) = nodes
        .expressions()
        .find(|(_, expr)| matches!(expr.kind, ExprKind::Call { .. }))
        .unwrap();
    let call = types.call_resolution(method).expect("explicit array index");
    assert_eq!(types.expr_field(call.receiver.unwrap()), Some(scores));
    assert!(
        matches!(call.target, CallTarget::TraitMethod { interface, .. } if Some(interface.declaration.clone()) == Some(Protocol::Index.definition()))
    );

    let text = include_str!("../../../tests/fixtures/analysis/external/host_invalid.kgr");
    let (snapshot, root) = analyze(text, true);
    let diagnostics = snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidIndexTarget { type_name, .. } if type_name == "Player")
        && d.span.is_some_and(|span| &text[span.start..span.end] == "player[0]")), "{diagnostics:?}");
}
