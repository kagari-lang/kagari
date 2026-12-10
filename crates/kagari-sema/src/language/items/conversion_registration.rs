//! An ordinary conversion trait retains its own checked result and selected implementation.
use crate::{db::SemanticDb, tests::with_foundation_sources, typeck::table::CallTarget};
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn source_conversion_keeps_the_sibling_impl_and_selected_result() {
    let module = |name: &str| ModuleIdentity::new("game", [name]).unwrap();
    let api = module("api");
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    sources.bind_module("api.kgr", api.clone()).unwrap();
    sources
        .set(
            "api.kgr",
            include_str!("../../../tests/fixtures/native/convert_trait.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    sources.bind_module("compat.kgr", module("compat")).unwrap();
    let root = sources
        .set(
            "compat.kgr",
            include_str!("../../../tests/fixtures/native/convert_sibling.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = db
        .snapshot(with_foundation_sources(sources.snapshot()), &cancel)
        .unwrap();
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    snapshot.check_program(root, &cancel).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let defs = file.declarations();
    let convert = defs
        .member(
            defs.source_root(&api).unwrap(),
            DefinitionKind::Trait,
            "Convert",
            0,
        )
        .unwrap();
    let member = defs
        .member(convert, DefinitionKind::Method, "convert", 0)
        .unwrap()
        .clone();
    let hir = &facts.lowered.module;
    let caller = hir
        .headers
        .functions
        .iter()
        .find(|f| f.name == "convert_flag")
        .unwrap();
    let call = hir
        .block(hir.function_body(caller.id).unwrap())
        .tail_expr()
        .unwrap();
    let types = facts.typed.type_table();
    let target = &types.call_resolution(call).unwrap().target;
    assert!(
        matches!(target, CallTarget::TraitMethod { method, interface } if *method == member && interface.arguments == [Ty::builtin(BuiltinType::Bool)])
    );
    assert!(
        matches!((types.expr_type(call)).as_ref().map(|ty| ty.kind()), Some(TyKind::Enum(output)) if output.declaration == binding::result_declaration() && output.arguments == [Ty::builtin(BuiltinType::I32), Ty::builtin(BuiltinType::I64)])
    );
}
