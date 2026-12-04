use super::*;
use crate::{
    aggregates::implementations::ImplementationSearchLimits,
    analysis::AnalysisDatabase,
    tests::{authored_sources, with_foundation_sources},
};
use kagari_types::language::binding;

#[test]
fn shared_indexes_keep_owner_member_and_impl_queries_reachable() {
    let sources = with_foundation_sources(authored_sources(
        &mut Default::default(),
        [
            (
                "pkg",
                "library",
                include_str!("../../tests/fixtures/analysis/external/library.kgr"),
            ),
            (
                "pkg",
                "root",
                "use core::fmt::Debug;\nuse core::option::Option;",
            ),
            ("isolated", "root", ""),
        ],
        &[],
    ));
    let cancel = CancellationToken::default();
    let snapshot = AnalysisDatabase::default()
        .signatures(sources, &cancel)
        .unwrap();
    let workspace = snapshot.aggregate_catalog();
    let view = |package| {
        workspace
            .for_module(
                &ModuleIdentity::new(package, ["root"]).unwrap(),
                snapshot.module_graph(),
                &cancel,
            )
            .unwrap()
    };
    let importing = view("pkg");
    let isolated = view("isolated");
    assert!(Arc::ptr_eq(&importing.indexes, &isolated.indexes));

    let owner = ModuleIdentity::new("pkg", ["library"]).unwrap();
    let native = workspace
        .native_types()
        .find(|item| item.id.module() == &owner)
        .unwrap();
    let structure = workspace
        .structures()
        .find(|item| item.id.module() == &owner)
        .unwrap();
    let contract = workspace
        .traits()
        .find(|item| item.id.module() == &owner)
        .unwrap();
    let implementation = workspace
        .implementations()
        .find(|item| item.id.module() == &owner)
        .unwrap();
    let option = binding::option_declaration();
    let variant = &workspace.enumeration(&option).unwrap().variants[0];
    let method = &contract.methods[0];

    assert_eq!(importing.native_type(&native.id), Some(native));
    assert_eq!(importing.structure(&structure.id), Some(structure));
    for field in [&native.fields[0], &structure.fields[0]] {
        assert_eq!(importing.field(&field.id), Some(field));
        assert!(isolated.field(&field.id).is_none());
    }
    assert_eq!(importing.variant(&variant.id), Some(variant));
    assert_eq!(importing.trait_method(&method.id), Some(method));
    assert_eq!(importing.language_enum(&option), Some(&option));
    assert_eq!(
        importing.language_trait(Protocol::Debug),
        workspace.language_trait(Protocol::Debug)
    );
    assert!(importing.language_trait(Protocol::Debug).is_some());
    assert!(
        importing
            .inherent_methods()
            .any(|item| item.declaration.module() == &owner)
    );

    assert!(isolated.native_type(&native.id).is_none());
    assert!(isolated.structure(&structure.id).is_none());
    assert!(isolated.trait_(&contract.id).is_none());
    assert!(isolated.enumeration(&option).is_none());
    assert!(isolated.variant(&variant.id).is_none());
    assert!(isolated.trait_method(&method.id).is_none());
    assert!(isolated.language_enum(&option).is_none());
    assert!(isolated.language_trait(Protocol::Debug).is_none());
    assert!(
        isolated
            .implementation_signature(&implementation.id)
            .is_none()
    );

    assert!(isolated.native_types().next().is_none());
    assert!(isolated.structures().next().is_none());
    assert!(isolated.traits().next().is_none());
    assert!(isolated.enumerations().next().is_none());
    assert!(isolated.inherent_methods().next().is_none());
    assert!(isolated.implementations().next().is_none());

    let select = |catalog: &AggregateCatalog, max_checks| {
        catalog.concrete_interface_implementation(
            &implementation.trait_type,
            &implementation.for_type,
            &Default::default(),
            ImplementationSearchLimits {
                max_checks,
                max_depth: 8,
            },
            &cancel,
        )
    };
    assert_eq!(
        select(&importing, 4096),
        Ok(Some((implementation.id.clone(), Vec::new())))
    );
    // Hidden candidates must not be charged against the caller's search budget.
    assert_eq!(select(&isolated, 0), Ok(None));
}
