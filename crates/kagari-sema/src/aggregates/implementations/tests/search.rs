use crate::aggregates::implementations::*;
use crate::tests::common;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};

fn definition(kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::new("pkg", ["module"]).unwrap()).unwrap();
    root.child(kind, name, 0).unwrap()
}

fn with_implementations(
    base: &AggregateCatalog,
    implementations: impl IntoIterator<Item = ImplementationSignature>,
) -> AggregateCatalog {
    let mut catalog = base.clone();
    let indexes = Arc::make_mut(&mut catalog.indexes);
    let reachable = Arc::make_mut(catalog.reachable.as_mut().unwrap());
    for module in indexes.modules.values_mut() {
        module.implementations.clear();
    }
    for implementation in implementations {
        let id = implementation.id.clone();
        reachable.insert(id.module().clone());
        indexes
            .modules
            .entry(id.module().clone())
            .or_default()
            .implementations
            .insert(id, Arc::new(implementation));
    }
    catalog
}

#[test]
fn bounded_trait_search_reuses_generic_matching_and_stops_growth() {
    let source = common::lower_ok("trait Marker<A> { type Output; fn get(self); }");
    let checked = crate::analyze_source(&source.source)
        .unwrap()
        .into_checked()
        .unwrap();

    let base = &checked.aggregates;
    let contract = base
        .traits()
        .find(|t| t.declaration.name == "Marker")
        .unwrap();
    let marker = contract.id.clone();
    let method = contract.methods[0].id.clone();
    let owner = definition(DefinitionKind::Impl, "");
    let target = owner.child(DefinitionKind::Function, "get", 0).unwrap();
    let parameter = NamedGenericParam {
        identity: GenericParam {
            owner: (&owner).into(),
            position: 0,
        },
        name: "T".into(),
    };
    let applied = |argument| NominalTy {
        associated_types: Default::default(),
        declaration: marker.clone(),
        arguments: vec![argument],
    };
    let signature = ImplementationSignature {
        associated_type_families: Default::default(),
        id: owner.clone(),
        trait_type: applied(parameter.as_type()),
        for_type: parameter.as_type(),
        generic_params: vec![parameter.clone()],
        bounds: Default::default(),
        methods: [(method.clone(), target.clone())].into(),
        default_placements: Default::default(),
    };
    let catalog = with_implementations(base, [signature.clone()]);
    let actual = Ty::builtin(BuiltinType::I32);
    let required = applied(actual.clone());
    let cancel = CancellationToken::default();
    let fresh_cancel = CancellationToken::default();
    let assumptions = GenericBounds::default();
    let search = |max_checks, max_depth, cancel| ImplementationSearchContext {
        assumptions: &assumptions,
        limits: ImplementationSearchLimits {
            max_checks,
            max_depth,
        },
        cancel,
    };
    for impossible in [
        NominalTy {
            declaration: definition(DefinitionKind::Trait, "Other"),
            ..required.clone()
        },
        NominalTy {
            arguments: Vec::new(),
            ..required.clone()
        },
    ] {
        // Even an impossible header consumes its candidate work before rejection.
        for (checks, expected) in [
            (0, Err(ImplementationSearchError::LimitExceeded)),
            (1, Ok(0)),
        ] {
            assert_eq!(
                catalog.implementation_count_bounded(
                    &impossible,
                    &actual,
                    search(checks, 4, &cancel),
                ),
                expected
            );
        }
    }
    assert_eq!(
        catalog.implementation_count_bounded(&required, &actual, search(1, 4, &cancel),),
        Ok(1)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&required, &actual, search(0, 4, &cancel),),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        catalog.implementation_method(&method, &required, &actual, search(1, 4, &cancel),),
        Ok(Some((target.clone(), vec![actual.clone()])))
    );
    assert_eq!(
        catalog.implementation_method(&method, &required, &actual, search(0, 4, &cancel),),
        Err(ImplementationSearchError::LimitExceeded)
    );
    // A caller can hold a contract from another view even if only the trait is reachable here.
    let mut trait_only = catalog.clone();
    assert!(Arc::make_mut(trait_only.reachable.as_mut().unwrap()).remove(owner.module()));
    assert!(trait_only.trait_method(&method).is_some());
    let implementation = catalog.implementation_signature(&owner).unwrap();
    assert_eq!(
        catalog.implementation_method_target(implementation, &method),
        Some(&target)
    );
    assert_eq!(
        trait_only.implementation_method_target(implementation, &method),
        None
    );

    cancel.cancel();
    assert_eq!(
        catalog.implementation_count_bounded(&required, &actual, search(1, 4, &cancel),),
        Err(ImplementationSearchError::Cancelled)
    );
    assert_eq!(
        catalog.implementation_method(&method, &required, &actual, search(1, 4, &cancel),),
        Err(ImplementationSearchError::Cancelled)
    );
    let empty = AggregateCatalog::default();
    assert_eq!(
        empty.implementation_count_bounded(&required, &actual, search(0, 0, &cancel),),
        Err(ImplementationSearchError::Cancelled)
    );
    assert_eq!(
        empty.implementation_method(&method, &required, &actual, search(0, 0, &cancel),),
        Err(ImplementationSearchError::Cancelled)
    );
    assert_eq!(
        empty.concrete_interface_implementation(
            &required,
            &actual,
            &assumptions,
            ImplementationSearchLimits {
                max_checks: 0,
                max_depth: 0,
            },
            &cancel,
        ),
        Err(ImplementationSearchError::Cancelled)
    );

    let duplicate = definition(DefinitionKind::Impl, "duplicate");
    let duplicate_target = duplicate.child(DefinitionKind::Function, "get", 0).unwrap();
    let ambiguous = with_implementations(
        base,
        [
            signature.clone(),
            ImplementationSignature {
                id: duplicate,
                trait_type: required.clone(),
                for_type: actual.clone(),
                generic_params: Vec::new(),
                methods: [(method.clone(), duplicate_target)].into(),
                ..signature.clone()
            },
        ],
    );
    for (checks, count) in [
        (1, Err(ImplementationSearchError::LimitExceeded)),
        (2, Ok(2)),
    ] {
        assert_eq!(
            ambiguous.implementation_count_bounded(
                &required,
                &actual,
                search(checks, 4, &fresh_cancel),
            ),
            count
        );
        assert_eq!(
            ambiguous.implementation_method(
                &method,
                &required,
                &actual,
                search(checks, 4, &fresh_cancel),
            ),
            count.map(|_| None)
        );
    }

    // A parameter that occurs only in an output is not determined by this request.
    let mut incomplete = signature.clone();
    let unbound = NamedGenericParam {
        identity: GenericParam {
            position: 1,
            ..parameter.identity()
        },
        name: "U".into(),
    };
    let member = marker
        .child(DefinitionKind::AssociatedType, "Output", 0)
        .unwrap();
    incomplete
        .trait_type
        .associated_types
        .insert(member, unbound.as_type());
    incomplete.generic_params.push(unbound);
    let incomplete_catalog = with_implementations(base, [incomplete]);
    assert_eq!(
        incomplete_catalog.implementation_count_bounded(
            &required,
            &actual,
            search(1, 0, &fresh_cancel)
        ),
        Ok(0)
    );

    let mut chained = signature;
    let next = definition(DefinitionKind::Trait, "Next");
    chained.bounds.insert(
        parameter.as_type(),
        vec![NominalTy {
            associated_types: Default::default(),
            declaration: next.clone(),
            arguments: vec![parameter.as_type()],
        }],
    );
    let next_impl = definition(DefinitionKind::Impl, "next");
    let next_parameter = NamedGenericParam {
        identity: GenericParam {
            owner: (&next_impl).into(),
            position: 0,
        },
        name: "U".into(),
    };
    let next_signature = ImplementationSignature {
        associated_type_families: Default::default(),
        id: next_impl,
        trait_type: NominalTy {
            associated_types: Default::default(),
            declaration: next.clone(),
            arguments: vec![next_parameter.as_type()],
        },
        for_type: next_parameter.as_type(),
        generic_params: vec![next_parameter.clone()],
        bounds: Default::default(),
        methods: Default::default(),
        default_placements: Default::default(),
    };
    let catalog = with_implementations(base, [chained, next_signature]);
    assert_eq!(
        catalog.implementation_count_bounded(&required, &actual, search(100, 0, &fresh_cancel),),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&required, &actual, search(100, 1, &fresh_cancel),),
        Ok(1)
    );
    assert_eq!(
        catalog.implementation_method(&method, &required, &actual, search(100, 0, &fresh_cancel),),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        catalog.implementation_method(&method, &required, &actual, search(100, 1, &fresh_cancel),),
        Ok(Some((target.clone(), vec![actual.clone()])))
    );

    let catalog = with_implementations(
        base,
        [catalog.implementation_signature(&owner).unwrap().clone()],
    );
    let open = Ty::parameter(GenericParam {
        owner: definition(DefinitionKind::Function, "caller").into(),
        position: 0,
    });
    assert_eq!(
        catalog.implementation_count_bounded(
            &applied(open.clone()),
            &open,
            search(100, 1, &fresh_cancel),
        ),
        Ok(0)
    );
    assert_eq!(
        catalog.implementation_method(
            &method,
            &applied(open.clone()),
            &open,
            search(100, 1, &fresh_cancel),
        ),
        Ok(None)
    );
    let assumptions = [(
        open.clone(),
        vec![NominalTy {
            declaration: next,
            arguments: vec![open.clone()],
            associated_types: Default::default(),
        }],
    )]
    .into_iter()
    .collect();
    let cancel = CancellationToken::default();
    let search = ImplementationSearchContext {
        assumptions: &assumptions,
        limits: ImplementationSearchLimits {
            max_checks: 100,
            max_depth: 1,
        },
        cancel: &cancel,
    };
    assert_eq!(
        catalog.implementation_count_bounded(&applied(open.clone()), &open, search,),
        Ok(1)
    );
    assert_eq!(
        catalog.implementation_method(&method, &applied(open.clone()), &open, search,),
        Ok(Some((target, vec![open])))
    );
}
