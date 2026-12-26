use super::*;
use crate::{
    aggregates::{
        implementations::{ImplementationSearchError, ImplementationSearchLimits},
        traits::trait_inheritance_closure,
    },
    db::SemanticDb,
    tests::{authored_sources, with_foundation_sources},
};
use kagari_types::language::binding;
use std::{iter, slice};

#[test]
fn duplicate_parent_at_capacity_does_not_consume_a_distinct_slot() {
    let root = DefinitionId::root(ModuleIdentity::root("test")).unwrap();
    let tag = |name: &str| NominalTy {
        declaration: root.child(DefinitionKind::Trait, name, 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let [start, left, right, shared] = ["Start", "A", "B", "Shared"].map(tag);
    let closure = |parents: &[NominalTy], leaves| {
        trait_inheritance_closure(
            &start,
            &Ty::unknown(),
            &CancellationToken::default(),
            &|id| {
                let edges = if id == &start.declaration {
                    parents.to_vec()
                } else if id == &left.declaration {
                    iter::once(shared.clone())
                        .chain((0..leaves).map(|n| tag(&format!("T{n}"))))
                        .collect()
                } else if id == &right.declaration {
                    vec![shared.clone()]
                } else {
                    vec![]
                };
                Some((vec![], edges))
            },
        )
    };
    let mut parents = [left.clone(), right.clone()];
    assert_eq!(closure(&parents, 4092).unwrap().len(), 4096);
    parents.reverse();
    assert_eq!(closure(&parents, 4092).unwrap().len(), 4096);
    assert_eq!(
        closure(&parents, 4093),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        closure(slice::from_ref(&start), 0),
        Err(ImplementationSearchError::LimitExceeded)
    );
}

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
    let snapshot = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let workspace = &snapshot.signature_facts(&cancel).unwrap().aggregates;
    let catalog_for = |package| {
        workspace
            .for_module(&ModuleIdentity::new(package, ["root"]).unwrap(), &cancel)
            .unwrap()
    };
    let importing_catalog = catalog_for("pkg");
    let isolated = catalog_for("isolated");
    assert!(Arc::ptr_eq(&importing_catalog.indexes, &isolated.indexes));
    let importing = importing_catalog.scope(&cancel).unwrap();
    let isolated = isolated.scope(&cancel).unwrap();
    let workspace = workspace.scope(&cancel).unwrap();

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
    // Use independent whole-catalog iteration as the owner-selection oracle.
    assert!(
        importing.native_types_in(&owner).eq(workspace
            .native_types()
            .filter(|item| item.id.module() == &owner))
    );
    assert!(
        importing
            .traits_in(&owner)
            .eq(workspace.traits().filter(|item| item.id.module() == &owner))
    );
    assert!(isolated.native_types_in(&owner).next().is_none());
    assert!(isolated.traits_in(&owner).next().is_none());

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
    assert_eq!(
        importing
            .associated_value_name_in_use(&variant.id, &variant.name, &cancel)
            .unwrap(),
        Some(true)
    );
    assert_eq!(
        isolated
            .associated_value_name_in_use(&variant.id, &variant.name, &cancel)
            .unwrap(),
        None
    );
    assert_eq!(importing.trait_method(&method.id), Some(method));
    assert_eq!(importing.language_enum(&option), Some(&option));
    assert_eq!(
        importing.language_trait(Protocol::Debug),
        workspace.language_trait(Protocol::Debug)
    );
    assert!(importing.language_trait(Protocol::Debug).is_some());
    let method = importing
        .inherent_methods()
        .find(|item| item.declaration.module() == &owner)
        .unwrap();
    assert!(
        importing
            .inherent_methods_for(&method.owner, &cancel)
            .any(|candidate| std::ptr::eq(candidate.unwrap(), method))
    );
    assert!(std::ptr::eq(
        importing
            .inherent_method_by_id(&method.declaration)
            .unwrap(),
        method
    ));
    assert!(std::ptr::eq(
        importing_catalog
            .inherent_method_by_id(&method.declaration)
            .unwrap(),
        method
    ));
    assert!(
        isolated
            .inherent_method_by_id(&method.declaration)
            .is_none()
    );

    assert!(isolated.native_type(&native.id).is_none());
    assert!(isolated.structure(&structure.id).is_none());
    assert!(isolated.trait_(&contract.id).is_none());
    assert!(isolated.enumeration(&option).is_none());
    assert!(isolated.variant(&variant.id).is_none());
    assert!(isolated.trait_method(&contract.methods[0].id).is_none());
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

    let select = |catalog: &CatalogView<'_>, max_checks| {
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

#[test]
fn catalog_equality_uses_selected_identities_not_graph_ids() {
    let cancel = CancellationToken::default();
    let [first, second, absent] = ["first", "second", "absent"].map(ModuleIdentity::root);
    let build = || {
        CatalogBuilder {
            module_ids: [first.clone(), second.clone()].into(),
            ..CatalogBuilder::default()
        }
        .finish_standalone(&cancel)
        .unwrap()
    };
    let left = build();
    let right = build();
    assert_ne!(left.indexes.graph_id, right.indexes.graph_id);
    assert_eq!(left, right);
    let left_first = left.for_module(&first, &cancel).unwrap();
    let right_first = right.for_module(&first, &cancel).unwrap();
    let right_second = right.for_module(&second, &cancel).unwrap();
    assert_eq!(left.reachability_stats(), (0, 0, 0));
    assert_eq!(left_first, right_first);
    // These synthetic modules have no signature records, but are still visible.
    assert_ne!(left_first, right_second);
    let blank = right.for_module(&absent, &cancel).unwrap();
    let disjoint = right_second.for_module(&first, &cancel).unwrap();
    assert_eq!(blank, disjoint);
    assert_ne!(blank, right);
    assert!(!right.scope(&cancel).unwrap().includes_module(&first));
    assert!(right_first.scope(&cancel).unwrap().includes_module(&first));
}
