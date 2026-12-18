use super::*;
use crate::{
    call_contracts::construction::evidence::{ConstructionRequirement, ConstructionSelection},
    declarations::{
        FnDecl,
        applications::ApplicationValidator,
        callable::{CallableImplementation, MethodPolicy},
        schema::operation_trait_shape_valid,
    },
    exec_types::{
        InterfaceTable,
        applications::{validate_function, validate_types},
    },
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::{Protocol, binding},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{collections::BTreeMap, slice};

fn id(module: &str, kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::single_file(module)).unwrap();
    root.child(kind, name, 0).unwrap()
}

fn fixture() -> (InterfaceCallContract, TraitDef) {
    let owner = id("generic-interface.kgr", DefinitionKind::Trait, "Map");
    let item = GenericParam {
        owner: (&owner).into(),
        position: 0,
    };
    let key = Ty::builtin(BuiltinType::String);
    let contract = TraitDef {
        conversion_adapter: None,
        name: "Map".into(),
        generic_params: vec![item.clone()],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        methods: vec![FnDecl {
            host_policy: None,
            implementation: CallableImplementation::Required,
            method_policy: MethodPolicy::default(),
            signature: FnSignatureCore {
                name: "map".into(),
                generic_params: vec![],
                bounds: vec![],
                params: vec![
                    Param {
                        name: "self".into(),
                        ty: Ty::self_type(owner.clone()),
                        mutable: false,
                    },
                    Param {
                        name: "f".into(),
                        ty: Ty::new(TyKind::Function {
                            params: vec![item.as_type()],
                            result: Box::new(key.clone()),
                        }),
                        mutable: false,
                    },
                ],
                return_type: Ty::tuple(vec![item.as_type(), key]),
            },
        }],
    };
    let call = InterfaceCallContract {
        constructions: vec![],
        normalizations: vec![],
        receiver: None,
        operations: vec![],
        interface: NominalTy {
            declaration: owner,
            arguments: vec![Ty::builtin(BuiltinType::I32)],
            associated_types: BTreeMap::new(),
        },
        method_slot: 0,
        arguments: vec![],
    };
    (call, contract)
}

#[test]
fn static_dispatch_substitutes_trait_and_method_binders_independently() {
    let (mut call, mut contract) = fixture();
    let cancel = CancellationToken::default();
    let item = contract.generic_params[0].as_type();
    let key = method_parameter(&call.interface.declaration, "map");
    let map = &mut contract.methods[0].signature;
    map.generic_params.push(key.clone());
    map.params[1].ty = Ty::new(TyKind::Function {
        params: vec![item.clone()],
        result: Box::new(key.as_type()),
    });
    map.return_type = Ty::tuple(vec![item, key.as_type()]);
    let key = Ty::builtin(BuiltinType::String);
    call.arguments = vec![key.clone()];
    assert!(matches!(
        call.signature(&contract, &cancel),
        Err(TypeTransformError::InvalidContract)
    ));

    let receiver = GenericParam {
        owner: id("caller.kgr", DefinitionKind::Function, "forward").into(),
        position: 0,
    };
    call.receiver = Some(receiver.as_type());
    let evidence = GenericBound {
        ty: receiver.as_type(),
        constraints: vec![call.interface.clone()],
    };
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(call.interface.declaration.clone(), &contract)],
        [],
        &cancel,
    )
    .unwrap();
    let signature = call.signature(&contract, &cancel).unwrap();
    assert!(signature.has_receiver);
    assert_eq!(signature.params[0], receiver.as_type());
    assert_eq!(
        signature.params[1],
        Ty::new(TyKind::Function {
            params: vec![Ty::builtin(BuiltinType::I32)],
            result: Box::new(key.clone()),
        })
    );
    assert_eq!(
        signature.result,
        Ty::tuple(vec![Ty::builtin(BuiltinType::I32), key])
    );
    assert!(
        !call
            .check(&contract, &catalog, &[receiver], &[evidence], &cancel)
            .unwrap()
    );
}

fn method_parameter(owner: &DefinitionId, name: &str) -> GenericParam {
    GenericParam {
        owner: owner.child(DefinitionKind::Method, name, 0).unwrap().into(),
        position: 0,
    }
}

#[test]
fn malformed_applications_and_erased_self_positions_are_rejected() {
    let (call, contract) = fixture();
    let cancel = CancellationToken::default();
    for mutation in 0..4 {
        let mut bad = call.clone();
        match mutation {
            0 => bad.arguments.push(Ty::builtin(BuiltinType::String)),
            1 => bad.interface.arguments.clear(),
            2 => bad.method_slot = 9,
            _ => {
                bad.interface.declaration =
                    id("generic-interface.kgr", DefinitionKind::Trait, "Other")
            }
        }
        assert!(bad.signature(&contract, &cancel).is_err());
    }
    let mut bad = contract.clone();
    bad.methods[0].signature.return_type = Ty::self_type(call.interface.declaration.clone());
    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    assert!(!call.check(&bad, &catalog, &[], &[], &cancel).unwrap());
}

#[test]
fn partial_associated_outputs_require_scoped_receiver_evidence() {
    let (mut call, mut contract) = fixture();
    let cancel = CancellationToken::default();
    let residual = call
        .interface
        .declaration
        .child(DefinitionKind::AssociatedType, "Residual", 0)
        .unwrap();
    contract.associated_types.push(AssociatedTypeDef {
        declaration: residual.clone(),
        generic_params: vec![],
        parameter_bounds: vec![],
        bounds: vec![],
    });
    contract.methods[0].signature.return_type = Ty::new(TyKind::Projection {
        receiver: Box::new(Ty::self_type(call.interface.declaration.clone())),
        interface: Box::new(call.interface.clone()),
        member: residual.clone(),
        arguments: vec![],
    });
    assert!(call.signature(&contract, &cancel).is_err());
    let parameter = GenericParam {
        owner: id("caller.kgr", DefinitionKind::Function, "forward").into(),
        position: 0,
    };
    call.receiver = Some(parameter.as_type());
    let signature = call.signature(&contract, &cancel).unwrap();
    assert_eq!(
        signature.result,
        Ty::new(TyKind::Projection {
            receiver: Box::new(parameter.as_type()),
            interface: Box::new(call.interface.clone()),
            member: residual,
            arguments: vec![],
        })
    );
    let evidence = GenericBound {
        ty: parameter.as_type(),
        constraints: vec![call.interface.clone()],
    };
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(call.interface.declaration.clone(), &contract)],
        [],
        &cancel,
    )
    .unwrap();
    assert!(
        !call
            .check(
                &contract,
                &catalog,
                slice::from_ref(&parameter),
                slice::from_ref(&evidence),
                &cancel
            )
            .unwrap()
    );
    assert!(
        !call
            .check(
                &contract,
                &catalog,
                &[],
                slice::from_ref(&evidence),
                &cancel
            )
            .unwrap()
    );
    assert!(
        !call
            .check(
                &contract,
                &catalog,
                slice::from_ref(&parameter),
                &[],
                &cancel
            )
            .unwrap()
    );
    call.interface.associated_types.insert(
        id("forged.kgr", DefinitionKind::AssociatedType, "Residual"),
        Ty::builtin(BuiltinType::I32),
    );
    assert!(call.signature(&contract, &cancel).is_err());
}

#[test]
fn static_constraint_calls_do_not_invent_a_receiver_argument() {
    let (mut call, mut contract) = fixture();
    let cancel = CancellationToken::default();
    contract.methods[0].signature.params.remove(0);
    contract.methods[0].signature.return_type = Ty::self_type(call.interface.declaration.clone());
    assert!(call.signature(&contract, &cancel).is_err());
    let parameter = GenericParam {
        owner: id("caller.kgr", DefinitionKind::Function, "forward").into(),
        position: 0,
    };
    call.receiver = Some(parameter.as_type());
    let signature = call.signature(&contract, &cancel).unwrap();
    assert!(!signature.has_receiver);
    assert_eq!(signature.params.len(), 1);
    assert_eq!(signature.result, parameter.as_type());
    contract.methods[0].signature.params.clear();
    let signature = call.signature(&contract, &cancel).unwrap();
    assert!(!signature.has_receiver);
    assert!(signature.params.is_empty());
    assert_eq!(signature.result, parameter.as_type());
    contract.methods[0].signature.params.push(Param {
        name: "value".into(),
        ty: Ty::self_type(call.interface.declaration.clone()),
        mutable: false,
    });
    let signature = call.signature(&contract, &cancel).unwrap();
    assert!(!signature.has_receiver);
    assert_eq!(signature.params, [parameter.as_type()]);
    let evidence = GenericBound {
        ty: parameter.as_type(),
        constraints: vec![call.interface.clone()],
    };
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(call.interface.declaration.clone(), &contract)],
        [],
        &cancel,
    )
    .unwrap();
    assert!(
        !call
            .check(
                &contract,
                &catalog,
                slice::from_ref(&parameter),
                slice::from_ref(&evidence),
                &cancel
            )
            .unwrap()
    );
    assert!(
        !call
            .check(
                &contract,
                &catalog,
                slice::from_ref(&parameter),
                &[],
                &cancel
            )
            .unwrap()
    );
    // Even when Self is absent from all value slots, its operation owner must
    // belong to the caller's checked type scope.
    contract.methods[0].signature.params.clear();
    contract.methods[0].signature.return_type = Ty::builtin(BuiltinType::I32);
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(call.interface.declaration.clone(), &contract)],
        [],
        &cancel,
    )
    .unwrap();
    assert!(
        !call
            .check(
                &contract,
                &catalog,
                slice::from_ref(&parameter),
                slice::from_ref(&evidence),
                &cancel
            )
            .unwrap()
    );
    assert!(
        !call
            .check(&contract, &catalog, &[], &[evidence], &cancel)
            .unwrap()
    );
}

#[test]
fn supplied_normalization_cannot_override_a_declared_signature() {
    let (mut call, contract) = fixture();
    let cancel = CancellationToken::default();
    let source = call.signature(&contract, &cancel).unwrap().result;
    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    assert!(call.check(&contract, &catalog, &[], &[], &cancel).unwrap());
    let assumption = GenericBound {
        ty: Ty::builtin(BuiltinType::Bool),
        constraints: vec![call.interface.clone()],
    };
    assert!(
        !call
            .check(&contract, &catalog, &[], &[assumption], &cancel)
            .unwrap()
    );
    let forged = Ty::tuple(vec![
        Ty::builtin(BuiltinType::Bool),
        Ty::builtin(BuiltinType::String),
    ]);
    call.normalizations.push(TypeNormalization {
        source,
        result: forged.clone(),
    });
    // Structural use can read the supplied physical signature, but independent
    // linked proof must reject the invented equality before execution.
    assert_eq!(call.signature(&contract, &cancel).unwrap().result, forged);
    assert!(!call.check(&contract, &catalog, &[], &[], &cancel).unwrap());

    let oversized = || {
        (0..26).fold(Ty::builtin(BuiltinType::I32), |ty, _| {
            Ty::tuple(vec![ty.clone(), ty])
        })
    };
    call.normalizations[0] = TypeNormalization {
        source: oversized(),
        result: oversized(),
    };
    assert!(matches!(
        call.signature(&contract, &cancel),
        Err(TypeTransformError::InvalidContract)
    ));
}

#[test]
fn executable_value_admission_checks_uncalled_generic_members_in_its_ancestry() {
    let (call, mut parent) = fixture();
    let cancel = CancellationToken::default();
    let child = id("client.kgr", DefinitionKind::Trait, "Child");
    let child_contract = TraitDef {
        conversion_adapter: None,
        name: "Child".into(),
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![call.interface.clone()],
        associated_types: vec![],
        associated_consts: vec![],
        methods: vec![],
    };
    let child = NominalTy {
        declaration: child,
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let validate = |parent: &TraitDef, application: &NominalTy| {
        let validator = ApplicationValidator::new(
            &cancel,
            None,
            |id: &DefinitionId| {
                if id == &call.interface.declaration {
                    Some(parent)
                } else if id == &child.declaration {
                    Some(&child_contract)
                } else {
                    None
                }
            },
            |_: &DefinitionId| None,
        );
        let parameter = GenericParam {
            owner: id("client.kgr", DefinitionKind::Function, "store").into(),
            position: 0,
        };
        let mut store = FnDecl {
            host_policy: None,
            implementation: CallableImplementation::Required,
            method_policy: MethodPolicy::default(),
            signature: FnSignatureCore {
                name: "store".into(),
                generic_params: vec![parameter.clone()],
                bounds: vec![GenericBound {
                    ty: parameter.as_type(),
                    constraints: vec![application.clone()],
                }],
                params: vec![Param {
                    name: "value".into(),
                    ty: parameter.as_type(),
                    mutable: false,
                }],
                return_type: Ty::builtin(BuiltinType::Unit),
            },
        };
        assert_eq!(validate_function(&validator, &store, &cancel), Ok(()));
        store.signature.params[0].ty = Ty::interface(application.clone());
        validate_function(&validator, &store, &cancel)
    };
    assert_eq!(validate(&parent, &call.interface), Ok(()));
    assert_eq!(validate(&parent, &child), Ok(()));

    let mut uncalled = parent.methods[0].clone();
    uncalled.signature.name = "uncalled".into();
    uncalled.signature.generic_params =
        vec![method_parameter(&call.interface.declaration, "uncalled")];
    parent.methods.push(uncalled);
    assert_eq!(
        validate(&parent, &call.interface),
        Err(TypeTransformError::InvalidContract)
    );
    assert_eq!(
        validate(&parent, &child),
        Err(TypeTransformError::InvalidContract)
    );

    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    // The selected slot itself still has a valid fixed signature.
    assert!(call.signature(&parent, &cancel).is_ok());
    assert!(!call.check(&parent, &catalog, &[], &[], &cancel).unwrap());
}

#[test]
fn iterable_dispatch_requires_equal_items_and_the_exact_cursor() {
    let (mut call, mut contract) = fixture();
    let cancel = CancellationToken::default();
    let iterable = Protocol::Iterable.definition();
    let iterator = Protocol::Iterator.definition();
    let member = |owner: &DefinitionId, name| {
        owner
            .child(DefinitionKind::AssociatedType, name, 0)
            .unwrap()
    };
    let item = member(&iterable, "Item");
    let iter = member(&iterable, "Iter");
    let next_item = member(&iterator, "Item");
    let application = |owner: &DefinitionId| NominalTy {
        declaration: owner.clone(),
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let project = |owner: &DefinitionId, member: &DefinitionId| {
        Ty::new(TyKind::Projection {
            receiver: Box::new(Ty::self_type(owner.clone())),
            interface: Box::new(application(owner)),
            member: member.clone(),
            arguments: vec![],
        })
    };
    let output = |declaration: &DefinitionId, bounds| AssociatedTypeDef {
        declaration: declaration.clone(),
        bounds,
        generic_params: vec![],
        parameter_bounds: vec![],
    };
    let cursor = |ty| NominalTy {
        associated_types: [(next_item.clone(), ty)].into(),
        ..application(&iterator)
    };
    contract.name = "Iterable".into();
    contract.generic_params.clear();
    contract.associated_types = vec![
        output(&item, vec![]),
        output(&iter, vec![cursor(project(&iterable, &item))]),
    ];
    let signature = &mut contract.methods[0].signature;
    signature.name = "iter".into();
    signature.params.truncate(1);
    signature.params[0].ty = Ty::self_type(iterable.clone());
    signature.return_type = project(&iterable, &iter);
    assert!(operation_trait_shape_valid(&iterable, &contract));
    let mut malformed = contract.clone();
    malformed.associated_types[1].bounds.clear();
    assert!(!operation_trait_shape_valid(&iterable, &malformed));
    malformed.associated_types[1]
        .bounds
        .push(cursor(project(&iterator, &next_item)));
    assert!(!operation_trait_shape_valid(&iterable, &malformed));

    let mut next = contract.clone();
    next.name = "Iterator".into();
    next.associated_types = vec![output(&next_item, vec![])];
    let signature = &mut next.methods[0].signature;
    signature.name = "next".into();
    signature.params[0].ty = Ty::self_type(iterator.clone());
    signature.return_type = binding::option(project(&iterator, &next_item));
    assert!(operation_trait_shape_valid(&iterator, &next));
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(iterator.clone(), &next), (iterable.clone(), &contract)],
        [],
        &cancel,
    )
    .unwrap();
    let scalar = Ty::builtin(BuiltinType::I32);
    let applied_iterator = Ty::interface(cursor(scalar.clone()));
    call.interface = NominalTy {
        associated_types: [(item, scalar), (iter.clone(), applied_iterator.clone())].into(),
        ..application(&iterable)
    };
    assert!(call.check(&contract, &catalog, &[], &[], &cancel).unwrap());
    assert_eq!(
        call.signature(&contract, &cancel).unwrap().result,
        applied_iterator
    );
    let validator = ApplicationValidator::new(
        &cancel,
        Some(&catalog),
        |id| catalog.trait_contract(id),
        |_| None,
    );
    // An unused field inside a generic tuple is still a closed view.
    let field = |view: &NominalTy| {
        let other = GenericParam {
            owner: (&iterable).into(),
            position: 0,
        };
        let ty = Ty::new(TyKind::Tuple(vec![
            other.as_type(),
            Ty::interface(view.clone()),
        ]));
        validate_types(&validator, [&ty], &cancel)
    };
    assert_eq!(field(&call.interface), Ok(()));

    call.interface.associated_types.insert(
        iter.clone(),
        Ty::interface(cursor(Ty::builtin(BuiltinType::Bool))),
    );
    assert!(!call.check(&contract, &catalog, &[], &[], &cancel).unwrap());
    assert_eq!(
        field(&call.interface),
        Err(TypeTransformError::InvalidContract)
    );
    call.interface.associated_types.remove(&iter);
    assert_eq!(
        dynamic_interface_valid(
            &[],
            &call.interface,
            &|id| catalog.trait_contract(id),
            Some(&catalog),
            &cancel
        ),
        Ok(false)
    );
    assert!(matches!(
        call.signature(&contract, &cancel),
        Err(TypeTransformError::InvalidContract)
    ));
}

#[test]
fn linked_dynamic_admission_resolves_closed_projections_across_the_surface() {
    let (mut call, mut service) = fixture();
    let cancel = CancellationToken::default();
    let other_id = id("projection.kgr", DefinitionKind::Trait, "Other");
    let member = other_id
        .child(DefinitionKind::AssociatedType, "Out", 0)
        .unwrap();
    let other = TraitDef {
        name: "Other".into(),
        conversion_adapter: None,
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![AssociatedTypeDef {
            declaration: member.clone(),
            generic_params: vec![],
            parameter_bounds: vec![],
            bounds: vec![],
        }],
        associated_consts: vec![],
        methods: vec![],
    };
    let other_view = NominalTy {
        declaration: other_id.clone(),
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let output = Ty::builtin(BuiltinType::I16);
    let integer = Ty::builtin(BuiltinType::I32);
    let table = InterfaceTable {
        method_origins: vec![],
        key: id("projection.kgr", DefinitionKind::Impl, "OtherForInt").into(),
        name: "OtherForInt".into(),
        for_type: integer.clone(),
        trait_type: Ty::interface(NominalTy {
            associated_types: [(member.clone(), output.clone())].into(),
            ..other_view.clone()
        }),
        methods: vec![],
        bounds: vec![],
        generic_params: vec![],
        associated_consts: vec![],
        associated_type_families: vec![],
    };
    let projection = |receiver| {
        Ty::new(TyKind::Projection {
            receiver: Box::new(receiver),
            interface: Box::new(other_view.clone()),
            member: member.clone(),
            arguments: vec![],
        })
    };
    let declaration = call.interface.declaration.clone();
    service.methods[0].signature.return_type = projection(service.generic_params[0].as_type());
    let mut sibling = service.methods[0].clone();
    sibling.signature.name = "uncalled".into();
    sibling.signature.bounds.push(GenericBound {
        ty: sibling.signature.return_type.clone(),
        constraints: vec![other_view.clone()],
    });
    service.methods.push(sibling);
    call.normalizations.push(TypeNormalization {
        source: projection(integer),
        result: output.clone(),
    });
    assert_eq!(call.signature(&service, &cancel).unwrap().result, output);
    let boxed = ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver: Ty::interface(call.interface.clone()),
            interface: call.interface.clone(),
        },
        selection: ConstructionSelection::Interface,
    };
    for (with_proof, non_object_safe, expected) in [
        (true, false, true),
        (false, false, false),
        (true, true, false),
    ] {
        let mut service = service.clone();
        if non_object_safe {
            service.methods[1].signature.return_type = Ty::self_type(declaration.clone());
        }
        let catalog = ProofCatalog::new(
            with_proof.then_some(&table).into_iter().collect(),
            [],
            [(declaration.clone(), &service), (other_id.clone(), &other)],
            [],
            &cancel,
        )
        .unwrap();
        assert_eq!(boxed.valid(&catalog, &[], &[], &cancel), Ok(expected));
        assert_eq!(
            call.check(&service, &catalog, &[], &[], &cancel),
            Ok(expected)
        );
    }
}

#[test]
fn dynamic_admission_checks_uncalled_members_and_call_constraints() {
    let (call, contract) = fixture();
    let cancel = CancellationToken::default();
    for mutation in 0..8 {
        let mut call = call.clone();
        let mut changed = contract.clone();
        let self_type = Ty::self_type(call.interface.declaration.clone());
        let item = changed.generic_params[0].as_type();
        match mutation {
            0 => changed.methods[0].signature.params[1].ty = Ty::array(Box::new(self_type)),
            1 => changed.methods[0].signature.bounds.push(GenericBound {
                ty: item,
                constraints: vec![NominalTy {
                    declaration: call.interface.declaration.clone(),
                    arguments: vec![self_type],
                    associated_types: BTreeMap::new(),
                }],
            }),
            2 => {
                let mut other = changed.methods[0].clone();
                other.signature.name = "static_member".into();
                other.signature.params.clear();
                other.signature.return_type = Ty::builtin(BuiltinType::I32);
                changed.methods.push(other);
            }
            3 => changed.methods[0].signature.bounds.push(GenericBound {
                ty: self_type,
                constraints: vec![call.interface.clone()],
            }),
            4 => {
                changed.methods.clear();
                changed.bounds.push(GenericBound {
                    ty: changed.generic_params[0].as_type(),
                    constraints: vec![NominalTy {
                        declaration: call.interface.declaration.clone(),
                        arguments: vec![self_type],
                        associated_types: BTreeMap::new(),
                    }],
                });
            }
            5 | 6 => {
                let member = call
                    .interface
                    .declaration
                    .child(DefinitionKind::AssociatedType, "Item", 0)
                    .unwrap();
                call.interface
                    .associated_types
                    .insert(member.clone(), Ty::builtin(BuiltinType::I32));
                changed.associated_types.push(AssociatedTypeDef {
                    declaration: member,
                    generic_params: vec![],
                    parameter_bounds: vec![],
                    bounds: vec![NominalTy {
                        declaration: call.interface.declaration.clone(),
                        arguments: vec![if mutation == 5 {
                            self_type
                        } else {
                            Ty::builtin(BuiltinType::I32)
                        }],
                        associated_types: BTreeMap::new(),
                    }],
                });
            }
            7 => changed.bounds.push(GenericBound {
                ty: item,
                constraints: vec![call.interface.clone()],
            }),
            _ => unreachable!(),
        }
        let valid = dynamic_interface_valid(
            &[],
            &call.interface,
            &|id| (*id == call.interface.declaration).then_some(&changed),
            None,
            &cancel,
        );
        assert_eq!(
            valid.unwrap(),
            matches!(mutation, 3 | 6 | 7),
            "mutation {mutation}"
        );
        if mutation == 7 {
            // The shape stays callable but its closed trait argument does not
            // implement the required interface. Missing dictionaries do not
            // turn this structural application into executable authority.
            let catalog = ProofCatalog::new(
                vec![],
                [],
                [(call.interface.declaration.clone(), &changed)],
                [],
                &cancel,
            )
            .unwrap();
            assert!(
                call.checked_dynamic_signature(&changed, &catalog, &cancel)
                    .unwrap()
                    .is_none()
            );
        }
    }
}
