use crate::aggregates::implementations::*;
use crate::{
    aggregates::{AggregateCatalog, CatalogBuilder, ModuleBuilder},
    db::SemanticDb,
    tests::{common, with_foundation_sources},
    typeck::trait_solver::tests::{assert_ambiguity_is_not_replayed, assert_replayed_unsatisfied},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};

fn definition(kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::new("pkg", ["module"]).unwrap()).unwrap();
    root.child(kind, name, 0).unwrap()
}

fn with_implementations(
    base: &CatalogView<'_>,
    implementations: impl IntoIterator<Item = ImplementationSignature>,
    cancel: &CancellationToken,
) -> AggregateCatalog {
    let mut builder = CatalogBuilder {
        language_items: base.indexes.language_items.clone(),
        modules: base
            .visible_modules()
            .map(|(id, indexes)| {
                (
                    id.clone(),
                    ModuleBuilder {
                        indexes: indexes.clone(),
                        ..Default::default()
                    },
                )
            })
            .collect(),
        ..CatalogBuilder::default()
    };
    builder.module_ids.extend(builder.modules.keys().cloned());
    for implementation in implementations {
        let id = implementation.id.clone();
        builder.module_ids.insert(id.module().clone());
        builder
            .modules
            .entry(id.module().clone())
            .or_default()
            .implementations
            .insert(id, implementation);
    }
    builder.finish_standalone(cancel).unwrap()
}

#[test]
fn bounded_trait_search_reuses_generic_matching_and_stops_growth() {
    let source = common::lower_ok("trait Marker<A> { type Output; fn get(self); }");
    let checked = crate::analyze_source(&source.source)
        .unwrap()
        .into_checked()
        .unwrap();

    let cancel = CancellationToken::default();
    let fresh_cancel = CancellationToken::default();
    let base = &checked.aggregates.scope(&cancel).unwrap();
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
    let snapshot = with_implementations(base, [signature.clone()], &cancel);
    let catalog = snapshot.scope(&cancel).unwrap();
    let actual = Ty::builtin(BuiltinType::I32);
    let required = applied(actual.clone());
    let assumptions = GenericBounds::default();
    let search = |max_checks, max_depth, cancel| ImplementationSearchContext {
        assumptions: &assumptions,
        limits: ImplementationSearchLimits {
            max_checks,
            max_depth,
        },
        cancel,
    };
    let concrete_catalog = with_implementations(
        base,
        [ImplementationSignature {
            trait_type: required.clone(),
            for_type: actual.clone(),
            generic_params: Vec::new(),
            ..signature.clone()
        }],
        &cancel,
    );
    let concrete = concrete_catalog.scope(&cancel).unwrap();
    let other = NominalTy {
        declaration: definition(DefinitionKind::Trait, "Other"),
        ..required.clone()
    };
    let arity_mismatch = NominalTy {
        arguments: Vec::new(),
        ..required.clone()
    };
    for (interface, receiver) in [
        (&other, &actual),
        (&required, &Ty::builtin(BuiltinType::Bool)),
    ] {
        assert_eq!(
            concrete.implementation_count_bounded(interface, receiver, search(0, 4, &cancel)),
            Ok(0)
        );
    }
    // A candidate with the same trait and receiver head charges before rejecting arity.
    assert_eq!(
        concrete.implementation_count_bounded(&arity_mismatch, &actual, search(0, 4, &cancel)),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        concrete.implementation_count_bounded(&arity_mismatch, &actual, search(1, 4, &cancel)),
        Ok(0)
    );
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
    // Independent tag heads must not exhaust a proof of one ordinary call.
    let mut tags = (0..4097).map(|n| {
        let name = format!("Tag{n}");
        let argument = Ty::structure(NominalTy {
            declaration: definition(DefinitionKind::Struct, &name),
            arguments: vec![],
            associated_types: Default::default(),
        });
        ImplementationSignature {
            id: definition(DefinitionKind::Impl, &name),
            trait_type: applied(argument),
            for_type: actual.clone(),
            generic_params: vec![],
            ..signature.clone()
        }
    });
    let tag = tags.next().unwrap();
    let other_receiver = ImplementationSignature {
        id: definition(DefinitionKind::Impl, "AnotherReceiver"),
        for_type: Ty::builtin(BuiltinType::Bool),
        ..tag.clone()
    };
    let tagged = with_implementations(base, tags.chain([tag.clone(), other_receiver]), &cancel);
    let view = tagged.scope(&cancel).unwrap();
    assert_eq!(
        view.implementation_count_bounded(&tag.trait_type, &actual, search(1, 4, &cancel)),
        Ok(1)
    );
    // A caller can hold a contract from another view even if only the trait is reachable here.
    let trait_only = AggregateCatalog {
        visibility: snapshot
            .reachability
            .trim_for_test(
                &snapshot.visibility,
                |module| module != owner.module(),
                &cancel,
            )
            .unwrap(),
        ..snapshot.clone()
    };
    let trait_only = trait_only.scope(&cancel).unwrap();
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
    let empty = empty.scope(&fresh_cancel).unwrap();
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
        &fresh_cancel,
    );
    let ambiguous = ambiguous.scope(&fresh_cancel).unwrap();
    assert_ambiguity_is_not_replayed(&ambiguous, &required, &actual, &fresh_cancel);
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
    let projected = Ty::new(TyKind::Projection {
        arguments: Vec::new(),
        receiver: Box::new(actual.clone()),
        interface: Box::new(NominalTy {
            associated_types: [(member.clone(), actual.clone())].into(),
            ..required.clone()
        }),
        member: member.clone(),
    });
    // One projection rewrite and one wildcard candidate are charged separately.
    assert_eq!(
        catalog.proves_requirement(&required, &projected, search(1, 4, &fresh_cancel)),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        catalog.proves_requirement(&required, &projected, search(2, 4, &fresh_cancel)),
        Ok(true)
    );
    incomplete
        .trait_type
        .associated_types
        .insert(member, unbound.as_type());
    incomplete.generic_params.push(unbound);
    let incomplete_catalog = with_implementations(base, [incomplete], &fresh_cancel);
    let incomplete_catalog = incomplete_catalog.scope(&fresh_cancel).unwrap();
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
    let catalog = with_implementations(base, [chained, next_signature], &fresh_cancel);
    let catalog = catalog.scope(&fresh_cancel).unwrap();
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
        &fresh_cancel,
    );
    let catalog = catalog.scope(&fresh_cancel).unwrap();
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

#[test]
fn iteration_proofs_use_only_the_requested_trait() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set(
            "cursor.kgr",
            include_str!("../../../../tests/fixtures/typeck/iteration-implementations.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let cancel = CancellationToken::default();
    let project = SemanticDb::default()
        .snapshot(with_foundation_sources(sources.snapshot()), &cancel)
        .unwrap();
    let analyzed = project.module(file).unwrap().analyze(&cancel).unwrap();
    assert!(
        analyzed.diagnostics().is_empty(),
        "{:?}",
        analyzed.diagnostics()
    );
    let facts = analyzed.facts();
    let catalog = &facts.aggregates.scope(&cancel).unwrap();
    let iterator = Protocol::Iterator.nominal(catalog).unwrap();
    let iterable = Protocol::Iterable.nominal(catalog).unwrap();
    let own_impl = |interface: &NominalTy| {
        catalog
            .implementations()
            .find(|implementation| {
                implementation.id.module() == facts.lowered.source.module_identity()
                    && implementation.trait_type.declaration == interface.declaration
                    && implementation
                        .trait_type
                        .associated_types
                        .values()
                        .any(|ty| ty == &Ty::builtin(BuiltinType::I32))
            })
            .unwrap()
    };
    let cursor_impl = own_impl(&iterator);
    let cursor = &cursor_impl.for_type;
    let mixed_impl = own_impl(&iterable);
    let mixed = &mixed_impl.for_type;
    let empty = GenericBounds::default();
    let assumed_iterator = [(cursor.clone(), vec![cursor_impl.trait_type.clone()])]
        .into_iter()
        .collect();
    let search = |max_checks| ImplementationSearchContext {
        assumptions: &empty,
        limits: ImplementationSearchLimits {
            max_checks,
            max_depth: 0,
        },
        cancel: &cancel,
    };
    assert_eq!(
        catalog.implementation_count_bounded(&iterator, cursor, search(1)),
        Ok(1)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&iterable, cursor, search(0)),
        Ok(0)
    );
    assert_eq!(
        catalog.proves_requirement(
            &mixed_impl.trait_type,
            cursor,
            ImplementationSearchContext {
                assumptions: &assumed_iterator,
                ..search(0)
            },
        ),
        Ok(false),
    );

    let bind_item = |mut interface: NominalTy, ty| {
        let item = catalog
            .associated_member(&interface.declaration, "Item")
            .unwrap();
        interface
            .associated_types
            .insert(item.clone(), Ty::builtin(ty));
        interface
    };
    let right_iterator = bind_item(iterator, BuiltinType::Bool);
    let right_iterable = bind_item(iterable.clone(), BuiltinType::I32);
    let wrong_iterable = bind_item(iterable.clone(), BuiltinType::Bool);
    assert_eq!(
        catalog.implementation_count_bounded(&right_iterator, mixed, search(1)),
        Ok(1)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&right_iterable, mixed, search(1)),
        Ok(1)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&wrong_iterable, mixed, search(1)),
        Ok(0)
    );
    assert_replayed_unsatisfied(
        catalog,
        &wrong_iterable,
        mixed,
        search(1).limits,
        1,
        &cancel,
    );

    let erased_cursor = Ty::interface(cursor_impl.trait_type.clone());
    assert_eq!(
        catalog.implementation_count_bounded(&right_iterable, &erased_cursor, search(1)),
        Ok(1)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&wrong_iterable, &erased_cursor, search(1)),
        Ok(0)
    );

    let equality = Protocol::PartialEq.nominal(catalog).unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let equality_search = |max_checks| ImplementationSearchContext {
        limits: ImplementationSearchLimits {
            max_checks,
            max_depth: 1,
        },
        ..search(max_checks)
    };
    // A primitive has no explicit equality candidate, but the intrinsic still charges.
    assert_eq!(
        catalog.implementation_count_bounded(&equality, &int, equality_search(0)),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&equality, &int, equality_search(1)),
        Ok(1)
    );
}
