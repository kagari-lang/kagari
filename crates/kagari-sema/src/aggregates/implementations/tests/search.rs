use crate::aggregates::implementations::*;
use crate::{
    aggregates::{AggregateCatalog, CatalogBuilder, ModuleBuilder},
    db::SemanticDb,
    tests::{common, with_foundation_sources},
    typeck::trait_solver::tests::assert_replayed_unsatisfied,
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
fn bounded_trait_search_charges_iterator_adaptation_to_the_caller() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set(
            "cursor.kgr",
            "use core::iter::Iterator;
use core::option::Option;
use core::option::Option::None;
struct Cursor {}
impl Iterator for Cursor {
    type Item = i32;
    fn next(self) -> Option<i32> { None }
}
"
            .into(),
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
    let implementation = catalog
        .implementations()
        .find(|implementation| {
            implementation.id.module() == facts.lowered.source.module_identity()
                && implementation.trait_type.declaration == iterator.declaration
        })
        .unwrap();
    let receiver = &implementation.for_type;
    let assumptions = GenericBounds::default();
    let search = |max_checks, max_depth| ImplementationSearchContext {
        assumptions: &assumptions,
        limits: ImplementationSearchLimits {
            max_checks,
            max_depth,
        },
        cancel: &cancel,
    };
    let count = |required: &NominalTy, checks, depth| {
        catalog.implementation_count_bounded(required, receiver, search(checks, depth))
    };
    // Iterable has no explicit bucket here, but proving Iterator spends one
    // check and one level of depth. Direct Iterator spends a check without nesting.
    assert_eq!(count(&iterator, 1, 0), Ok(1));
    assert_eq!(
        count(&iterable, 0, 1),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        count(&iterable, 1, 0),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(count(&iterable, 1, 1), Ok(1));

    let equality = Protocol::PartialEq.nominal(catalog).unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    // A primitive has no explicit equality candidate, but the intrinsic still charges.
    assert_eq!(
        catalog.implementation_count_bounded(&equality, &int, search(0, 1)),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        catalog.implementation_count_bounded(&equality, &int, search(1, 1)),
        Ok(1)
    );

    let item = catalog
        .associated_member(&iterable.declaration, "Item")
        .unwrap();
    let iter = catalog
        .associated_member(&iterable.declaration, "Iter")
        .unwrap();
    let mut constrained = iterable;
    constrained
        .associated_types
        .insert(item.clone(), Ty::builtin(BuiltinType::I32));
    constrained
        .associated_types
        .insert(iter.clone(), receiver.clone());
    assert_eq!(count(&constrained, 1, 1), Ok(1));
    let mut wrong_item = constrained.clone();
    wrong_item
        .associated_types
        .insert(item.clone(), Ty::builtin(BuiltinType::Bool));
    assert_eq!(count(&wrong_item, 1, 1), Ok(0));
    let mut wrong_iter = constrained.clone();
    wrong_iter
        .associated_types
        .insert(iter.clone(), Ty::builtin(BuiltinType::I32));
    assert_eq!(count(&wrong_iter, 0, 0), Ok(0));

    let iterator_item = catalog
        .associated_member(&iterator.declaration, "Item")
        .unwrap();
    let mut conflicting = implementation.clone();
    conflicting.id = definition(DefinitionKind::Impl, "conflicting_iterator");
    conflicting
        .trait_type
        .associated_types
        .insert(iterator_item.clone(), Ty::builtin(BuiltinType::Bool));
    let ambiguous = with_implementations(
        catalog,
        [implementation.clone(), conflicting.clone()],
        &cancel,
    );
    let ambiguous = ambiguous.scope(&cancel).unwrap();
    assert_eq!(
        ambiguous.implementation_count_bounded(&constrained, receiver, search(1, 1)),
        Err(ImplementationSearchError::LimitExceeded)
    );
    assert_eq!(
        ambiguous.implementation_count_bounded(&constrained, receiver, search(2, 1)),
        Ok(0),
        "an Item constraint cannot select between competing Iterator implementations"
    );

    let assumptions = [(receiver.clone(), vec![implementation.trait_type.clone()])]
        .into_iter()
        .collect();
    assert_eq!(
        catalog.implementation_count_bounded(
            &constrained,
            receiver,
            ImplementationSearchContext {
                assumptions: &assumptions,
                ..search(0, 0)
            },
        ),
        Ok(1),
        "a caller's Iterator bound does not require a second candidate scan"
    );

    // Model both contracts directly so declaration overlap diagnostics do not
    // stand in for the output check. Explicit Iterable returns Cursor, not Mixed.
    let mixed = Ty::new(TyKind::Struct(NominalTy {
        declaration: definition(DefinitionKind::Struct, "Mixed"),
        arguments: Vec::new(),
        associated_types: Default::default(),
    }));
    conflicting.for_type = mixed.clone();
    let mut bool_iterator = iterator;
    bool_iterator
        .associated_types
        .insert(iterator_item.clone(), Ty::builtin(BuiltinType::Bool));
    let explicit_iterable = ImplementationSignature {
        id: definition(DefinitionKind::Impl, "explicit_iterable"),
        trait_type: constrained.clone(),
        for_type: mixed.clone(),
        methods: Default::default(),
        ..implementation.clone()
    };
    let both = with_implementations(
        catalog,
        [implementation.clone(), conflicting, explicit_iterable],
        &cancel,
    );
    let both = both.scope(&cancel).unwrap();

    wrong_item.associated_types.remove(iter);
    assert_eq!(
        both.proves_requirement(&wrong_item, &mixed, search(1, 1)),
        Ok(false),
        "the explicit Iterable's i32 output cannot be replaced by Iterator's bool output"
    );
    assert_replayed_unsatisfied(&both, &wrong_item, &mixed, search(1, 1).limits, 1, &cancel);
    assert_eq!(
        both.implementation_count_bounded(&wrong_item, &mixed, search(1, 0)),
        Ok(0),
        "the explicit mismatch does not trigger a nested Iterator scan"
    );
    assert_eq!(
        both.implementation_count_bounded(&constrained, &mixed, search(1, 0)),
        Ok(1)
    );
    assert_eq!(
        both.implementation_count_bounded(&bool_iterator, &mixed, search(1, 0)),
        Ok(1)
    );
}
