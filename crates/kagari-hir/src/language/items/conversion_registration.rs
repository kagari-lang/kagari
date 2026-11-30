//! An ordinary conversion trait retains its own checked result and selected implementation.
use crate::{
    analysis::AnalysisDatabase, tests::with_foundation_sources, typeck::table::CallTarget,
    types::TypeId,
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, PackageId};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{language::binding, scalar::BuiltinType};

#[test]
fn source_conversion_keeps_the_sibling_impl_and_selected_result() {
    let module = |name: &str| ModuleIdentity {
        package: PackageId("game".into()),
        path: vec![name.into()],
    };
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
    let mut db = AnalysisDatabase::default();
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
    let file = snapshot.file(root).unwrap();
    let diagnostics = file.result().diagnostics();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    snapshot.check_program(root, &cancel).unwrap();
    let facts = file.result().facts();
    let defs = file.definitions();
    let convert = defs
        .lookup_child(
            defs.lookup_root(&api).unwrap(),
            DefinitionKind::Trait,
            "Convert",
            0,
        )
        .unwrap();
    let member = defs
        .lookup_child(convert, DefinitionKind::Method, "convert", 0)
        .unwrap();
    let hir = &facts.lowered.module;
    let caller = hir
        .functions
        .iter()
        .find(|f| f.name == "convert_flag")
        .unwrap();
    let call = hir
        .block(caller.implementation.script_body().unwrap())
        .tail_expr
        .unwrap();
    let types = facts.typed.type_table();
    let target = &types.call_resolution(call).unwrap().target;
    assert!(
        matches!(target, CallTarget::TraitMethod { method, interface } if *method == member && interface.arguments == [TypeId::Builtin(BuiltinType::Bool)])
    );
    assert!(
        matches!(types.expr_type(call), Some(TypeId::Enum(output)) if Some(output.declaration) == defs.lookup(&binding::result_declaration()) && output.arguments == [TypeId::Builtin(BuiltinType::I32), TypeId::Builtin(BuiltinType::I64)])
    );
}
