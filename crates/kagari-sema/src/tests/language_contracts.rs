use crate::{
    aggregates::AggregateCatalog,
    compile_input::provider::project_provider_modules,
    db::SemanticDb,
    language::semantics::{ProtocolSemantics, intrinsic_holds},
    tests::with_standard_sources,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind, inheritance},
};

#[test]
fn portable_collection_view_preserves_concrete_iterator_proofs() {
    let cancel = CancellationToken::default();
    let list_path = DefinitionId::root(ModuleIdentity::new("kagari-std", ["collections"]).unwrap())
        .unwrap()
        .child(DefinitionKind::Trait, "List", 0)
        .unwrap();
    let owners = [
        list_path.module().clone(),
        Protocol::Index.module(),
        Protocol::Iterable.module(),
        Protocol::Iterator.module(),
    ];
    let signatures = SemanticDb::default()
        .snapshot(with_standard_sources(SourceSnapshot::default()), &cancel)
        .unwrap();
    let files = signatures
        .modules()
        .filter(|file| owners.contains(file.source().module_identity()))
        .map(|file| file.source().id());
    let modules = project_provider_modules(&signatures, files, &cancel).unwrap();
    let lookup = |id: &DefinitionId| {
        if id.kind() != Some(DefinitionKind::Trait) || id.occurrence() != Some(0) || id.depth() != 1
        {
            return None;
        }
        modules
            .iter()
            .find(|module| &module.identity == id.module())?
            .traits
            .iter()
            .find(|contract| Some(contract.name.as_str()) == id.name())
            .map(|contract| contract.ancestry())
    };
    let list = NominalTy {
        declaration: list_path,
        arguments: vec![Ty::builtin(BuiltinType::I32)],
        associated_types: Default::default(),
    };
    let receiver = Ty::interface(list.clone());
    let original = inheritance::trait_closure(&list, &receiver, &cancel, &lookup).unwrap();
    let views = inheritance::interface_views(&list, &receiver, &cancel, &lookup).unwrap();
    let iter = Protocol::Iterable
        .definition()
        .child(DefinitionKind::AssociatedType, "Iter", 0)
        .unwrap();
    let original = original
        .iter()
        .find(|parent| Protocol::from_definition(&parent.declaration) == Some(Protocol::Iterable))
        .unwrap();
    assert!(!original.associated_types.contains_key(&iter));
    let view = views
        .iter()
        .find(|parent| Protocol::from_definition(&parent.declaration) == Some(Protocol::Iterable))
        .unwrap();
    assert!(
        matches!((view.associated_types[&iter]).kind(), TyKind::Trait(iterator)
        if Protocol::from_definition(&iterator.declaration) == Some(Protocol::Iterator)
            && iterator.associated_types[&iterator.declaration.child(DefinitionKind::AssociatedType, "Item", 0).unwrap()] == Ty::builtin(BuiltinType::I32))
    );
    let mut actual = original.clone();
    actual
        .associated_types
        .insert(iter, Ty::array(Box::new(Ty::builtin(BuiltinType::I32))));
    let receiver = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    assert_eq!(
        inheritance::interface_views(&actual, &receiver, &cancel, &lookup).unwrap()[0],
        actual
    );
}

fn diagnostics(text: &str) -> Vec<String> {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("contracts.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &CancellationToken::default(),
        )
        .unwrap();
    snapshot
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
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
    let mut analysis = SemanticDb::default();
    let snapshot = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let errors = snapshot
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(errors.is_empty(), "{errors:#?}");
    snapshot.check_program(file, &Default::default()).unwrap();
}

#[test]
fn intrinsic_equality_without_providers_does_not_fabricate_nominal_views() {
    let aggregates = AggregateCatalog::default();
    let catalog = aggregates.scope(&CancellationToken::default()).unwrap();
    let bounds = Default::default();
    let integer = Ty::builtin(BuiltinType::I32);
    let float = Ty::builtin(BuiltinType::F64);
    for source in [None, Some(&catalog)] {
        for protocol in [Protocol::Eq, Protocol::Hash, Protocol::PartialEq] {
            assert!(intrinsic_holds(protocol, &integer, source, &bounds));
            assert!(intrinsic_holds(
                protocol,
                &Ty::tuple(vec![integer.clone()]),
                source,
                &bounds
            ));
            assert_eq!(
                intrinsic_holds(protocol, &float, source, &bounds),
                protocol == Protocol::PartialEq
            );
            assert_eq!(protocol.nominal(&catalog), None);
        }
    }
}
