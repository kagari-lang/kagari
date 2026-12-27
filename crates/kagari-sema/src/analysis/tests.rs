use crate::Arc;
use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::typeck::table::CallTarget;
use kagari_base::cancellation::CancellationToken;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn checked_program_rejects_nested_recovery_in_prepared_signatures() {
    use crate::{
        program::ProgramCheckError,
        semantic::signatures::{BodySignatures, TypedFunctionBuffer},
    };

    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "scope.kgr",
            include_str!("../../tests/fixtures/native/provider_scope.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let cancel = CancellationToken::default();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    snapshot
        .check_program(id, &cancel)
        .expect("authored generic signature");
    let file = snapshot.module(id).unwrap();
    for recovery in [Ty::infer(23), Ty::unknown(), Ty::error()] {
        let mut result = file.analyze(&cancel).unwrap().clone();
        let signatures = result.facts.typed.signatures();
        let mut functions = signatures
            .functions()
            .iter()
            .cloned()
            .collect::<TypedFunctionBuffer>();
        let function = functions
            .iter_mut()
            .find(|function| function.name == "echo")
            .unwrap();
        function.return_type = Ty::tuple(vec![function.return_type.clone(), recovery]);
        result.facts.typed.signatures =
            Arc::new(BodySignatures::new(functions, signatures.statics().clone()));
        let mut corrupted = SemanticDb::default()
            .snapshot(sources.snapshot(), &cancel)
            .unwrap();
        let module = corrupted.module(id).unwrap();
        let mut analysis = module.analyze(&cancel).unwrap().clone();
        analysis.facts.typed.signatures = result.facts.typed.signatures;
        corrupted.replace_test_analysis(id, analysis);
        assert!(matches!(corrupted.check_program(id, &cancel),
            Err(ProgramCheckError::UnresolvedTypes(file)) if file == id));
    }
}

#[test]
fn full_body_checks_follow_current_signatures_without_changing_old_facts() {
    let mut sources = SourceDatabase::default();
    let text = "fn a() -> i32 { 1 } fn b() -> i32 { a() }";
    let file = sources
        .set("body.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let token = CancellationToken::default();
    let old = db.snapshot(sources.snapshot(), &token).unwrap();
    let check_call = |snapshot: &ProjectView, return_type| {
        let facts = snapshot
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts();
        let a = &facts.lowered.module.headers.functions[0];
        let b = &facts.lowered.module.headers.functions[1];
        let call = facts
            .lowered
            .module
            .block(facts.lowered.module.function_body(b.id).unwrap())
            .tail_expr()
            .unwrap();
        let resolution = facts.typed.type_table.call_resolution(call).unwrap();
        assert_eq!(resolution.target, CallTarget::Function(a.id));
        assert_eq!(
            resolution.signature.unwrap().return_type,
            Ty::builtin(return_type)
        );
    };

    sources
        .set(
            "body.kgr",
            text.replace("{ 1 }", "{ 100 + 2 }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let current = db.snapshot(sources.snapshot(), &token).unwrap();
    let fresh = SemanticDb::default()
        .snapshot(sources.snapshot(), &token)
        .unwrap();
    for snapshot in [&current, &fresh] {
        check_call(snapshot, BuiltinType::I32);
        snapshot.check_program(file, &token).unwrap();
    }
    let current_file = current.module(file).unwrap();
    let fresh_file = fresh.module(file).unwrap();
    let current_facts = current_file.analyze(&Default::default()).unwrap().facts();
    let fresh_facts = fresh_file.analyze(&Default::default()).unwrap().facts();
    current_facts.typed.type_table.assert_same_source_facts(
        &fresh_facts.typed.type_table,
        current_facts.lowered.module.nodes.arena(),
        fresh_facts.lowered.module.nodes.arena(),
    );

    sources
        .set(
            "body.kgr",
            text.replace("i32 { 1 }", "bool { true }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let broken = db.snapshot(sources.snapshot(), &token).unwrap();
    check_call(&broken, BuiltinType::Bool);
    assert!(matches!(
        broken.module(file).unwrap().analyze(&Default::default()).unwrap().diagnostics(),
        [diagnostic] if matches!(&diagnostic.kind, DiagnosticKind::ReturnTypeMismatch { expected, found, .. } if expected == "i32" && found == "bool")
    ));
    check_call(&old, BuiltinType::I32);
    assert_eq!(old.module(file).unwrap().source().text(), text);
    old.check_program(file, &token).unwrap();
}

mod arena;
mod associated_const;
mod callable;
mod completion;
mod constructor;
mod gat;
mod generic_type;
mod identity;
mod member;
mod namespace;
mod owner;
mod payload;
mod prelude;
mod ranges;
mod scoped_identity;
mod signature;
mod statics;
mod trait_catalog;
mod trait_identity;
mod trait_reference;
mod type_application;
mod type_name;
