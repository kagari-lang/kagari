use crate::{
    aggregates::AggregateCatalog,
    analysis::AnalysisDatabase,
    compile_input::provider::project_provider_modules,
    language::semantics::{ProtocolSemantics, intrinsic_holds},
    tests::with_standard_sources,
    types::TypeId,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, map::DefinitionContext, table::DefinitionId},
};
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};
use kagari_stdlib::identity as library;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, inheritance},
};

#[test]
fn portable_collection_view_preserves_concrete_iterator_proofs() {
    let cancel = CancellationToken::default();
    let list_path = library::trait_id("List");
    let owners = [
        list_path.module().clone(),
        Protocol::Index.module(),
        Protocol::Iterable.module(),
        Protocol::Iterator.module(),
    ];
    let signatures = AnalysisDatabase::default()
        .signatures(with_standard_sources(SourceSnapshot::default()), &cancel)
        .unwrap();
    let files = signatures
        .declaration_snapshot()
        .files()
        .filter(|file| owners.contains(file.source().module_identity()))
        .map(|file| file.source().id());
    let modules = project_provider_modules(&signatures, files, &cancel).unwrap();
    let definitions = modules.first().expect("projected trait owners").definitions;
    let lookup = |id: &DefinitionId| {
        let view = definitions.resolve(*id).ok()?;
        let member = view.last()?;
        if member.kind != DefinitionKind::Trait || member.occurrence != 0 {
            return None;
        }
        modules
            .iter()
            .find(|module| &module.identity == view.module())?
            .traits
            .iter()
            .find(|contract| contract.name == member.name)
    };
    let list = NominalTy {
        declaration: definitions.lookup(&list_path).unwrap(),
        arguments: vec![Ty::Builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    };
    let receiver = Ty::Trait(list.clone());
    let original = inheritance::trait_closure(&list, &receiver, &cancel, &lookup).unwrap();
    let views =
        inheritance::interface_views(&list, &receiver, &cancel, definitions, &lookup).unwrap();
    let iter = definitions
        .lookup_child(
            Protocol::Iterable.definition(definitions).unwrap(),
            DefinitionKind::AssociatedType,
            "Iter",
            0,
        )
        .unwrap();
    let original = original
        .iter()
        .find(|parent| {
            Protocol::from_definition(&parent.declaration, definitions) == Some(Protocol::Iterable)
        })
        .unwrap();
    assert!(!original.associated_types.contains_key(&iter));
    let view = views
        .iter()
        .find(|parent| {
            Protocol::from_definition(&parent.declaration, definitions) == Some(Protocol::Iterable)
        })
        .unwrap();
    assert!(matches!(&view.associated_types[&iter], Ty::Trait(iterator)
        if Protocol::from_definition(&iterator.declaration, definitions) == Some(Protocol::Iterator)
            && iterator.associated_types[&definitions.lookup_child(iterator.declaration, DefinitionKind::AssociatedType, "Item", 0).unwrap()] == Ty::Builtin(BuiltinType::I32)));
    let mut actual = original.clone();
    actual
        .associated_types
        .insert(iter, Ty::Array(Box::new(Ty::Builtin(BuiltinType::I32))));
    let receiver = Ty::Array(Box::new(Ty::Builtin(BuiltinType::I32)));
    assert_eq!(
        inheritance::interface_views(&actual, &receiver, &cancel, definitions, &lookup).unwrap()[0],
        actual
    );
}

fn diagnostics(text: &str) -> Vec<String> {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("contracts.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = AnalysisDatabase::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &CancellationToken::default(),
        )
        .unwrap();
    snapshot
        .file(id)
        .unwrap()
        .result()
        .diagnostics()
        .iter()
        .map(|diagnostic| format!("{:?}", diagnostic.kind))
        .collect()
}

#[test]
fn iterable_requires_a_real_iterator_with_the_same_item() {
    let errors = diagnostics(
        r#"
        struct Items {}
        impl Iterable for Items {
            type Item = i32;
            type Iter = i32;
            fn iter(self) -> i32 { 0 }
        }
    "#,
    );
    assert!(
        errors
            .iter()
            .any(|error| error.contains("InvalidAssociatedType")
                && error.contains("Iter")
                && error.contains("declared bound")),
        "{errors:#?}"
    );
    let errors = diagnostics(
        r#"
        struct Cursor {}
        impl Iterator for Cursor {
            type Item = bool;
            fn next(self) -> Option<bool> { None }
        }
        struct Items {}
        impl Iterable for Items {
            type Item = i32;
            type Iter = Cursor;
            fn iter(self) -> Cursor { Cursor {} }
        }
    "#,
    );
    assert!(
        errors
            .iter()
            .any(|error| error.contains("InvalidAssociatedType")
                && error.contains("Iter")
                && error.contains("declared bound")),
        "{errors:#?}"
    );
}

#[test]
fn builtin_arrays_type_check_without_installed_library_declarations() {
    let mut sources = SourceDatabase::default();
    let file = sources.set("arrays-only.kgr", "fn first<T>(values: [T]) -> T { values[0] } fn main() -> i32 { val empty: [u8] = []; var data: [i32] = [1, 2]; val alias = data; alias[0] = 42; data = [9]; first(alias) }".into(), SourceLayer::Base).unwrap();
    let mut analysis = AnalysisDatabase::default();
    let snapshot = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let errors = snapshot.file(file).unwrap().result().diagnostics();
    assert!(errors.is_empty(), "{errors:#?}");
    snapshot.check_program(file, &Default::default()).unwrap();
}

#[test]
fn intrinsic_equality_without_providers_does_not_fabricate_nominal_views() {
    let definitions = DefinitionContext::new().unwrap().snapshot();
    let catalog = AggregateCatalog::default();
    let bounds = Default::default();
    let integer = TypeId::Builtin(BuiltinType::I32);
    let float = TypeId::Builtin(BuiltinType::F64);
    for source in [None, Some(&catalog)] {
        for protocol in [Protocol::Eq, Protocol::Hash, Protocol::PartialEq] {
            assert!(intrinsic_holds(
                &definitions,
                protocol,
                &integer,
                source,
                &bounds
            ));
            assert!(intrinsic_holds(
                &definitions,
                protocol,
                &TypeId::Tuple(vec![integer.clone()]),
                source,
                &bounds
            ));
            assert_eq!(
                intrinsic_holds(&definitions, protocol, &float, source, &bounds),
                protocol == Protocol::PartialEq
            );
            assert_eq!(protocol.nominal(&definitions), None);
        }
    }
}
