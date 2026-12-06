use super::*;
use crate::call_contracts::construction::evidence::{
    ConstructionRequirement, ConstructionSelection,
};
use crate::declarations::{
    FnDecl,
    callable::{CallableImplementation, MethodPolicy},
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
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
    let key = GenericParam {
        owner: owner
            .child(DefinitionKind::Method, "map", 0)
            .unwrap()
            .into(),
        position: 0,
    };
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
                generic_params: vec![key.clone()],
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
                            result: Box::new(key.as_type()),
                        }),
                        mutable: false,
                    },
                ],
                return_type: Ty::tuple(vec![item.as_type(), key.as_type()]),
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
        arguments: vec![Ty::builtin(BuiltinType::String)],
    };
    (call, contract)
}

#[test]
fn interface_application_substitutes_both_binders_inside_callbacks_and_results() {
    let (mut call, contract) = fixture();
    let cancel = CancellationToken::default();
    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
    for key in [
        Ty::builtin(BuiltinType::I32),
        Ty::tuple(vec![Ty::builtin(BuiltinType::String)]),
    ] {
        call.arguments = vec![key.clone()];
        let signature = call.signature(&contract, &cancel).unwrap();
        assert!(signature.has_receiver);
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
        assert!(call.check(&contract, &catalog, &[], &[], &cancel).unwrap());
    }
}

#[test]
fn forwarded_parameters_require_the_callers_scope_and_bound_evidence() {
    let (mut call, mut contract) = fixture();
    let cancel = CancellationToken::default();
    let marker = NominalTy {
        declaration: id("generic-interface.kgr", DefinitionKind::Trait, "Marker"),
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let key = contract.methods[0].signature.generic_params[0].as_type();
    contract.methods[0].signature.bounds.push(GenericBound {
        ty: key,
        constraints: vec![marker.clone()],
    });
    let parameter = GenericParam {
        owner: id("caller.kgr", DefinitionKind::Function, "forward").into(),
        position: 0,
    };
    call.arguments = vec![parameter.as_type()];
    let evidence = GenericBound {
        ty: parameter.as_type(),
        constraints: vec![marker.clone()],
    };
    let marker_contract = TraitDef {
        conversion_adapter: None,
        name: "Marker".into(),
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        associated_types: vec![],
        associated_consts: vec![],
        methods: vec![],
    };
    let catalog = ProofCatalog::new(
        vec![],
        [],
        [(marker.declaration.clone(), &marker_contract)],
        [],
        &cancel,
    )
    .unwrap();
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
    call.constructions.push(ConstructionWitness {
        requirement: ConstructionRequirement {
            receiver: parameter.as_type(),
            interface: marker,
        },
        selection: ConstructionSelection::Forward,
    });
    assert!(
        call.check(
            &contract,
            &catalog,
            slice::from_ref(&parameter),
            slice::from_ref(&evidence),
            &cancel
        )
        .unwrap()
    );
    call.constructions.push(call.constructions[0].clone());
    assert!(
        !call
            .check(&contract, &catalog, &[parameter], &[evidence], &cancel)
            .unwrap()
    );
}

#[test]
fn malformed_applications_and_erased_self_positions_are_rejected() {
    let (call, contract) = fixture();
    let cancel = CancellationToken::default();
    for mutation in 0..4 {
        let mut bad = call.clone();
        match mutation {
            0 => bad.arguments.clear(),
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
        call.check(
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
        call.check(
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
        call.check(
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
    let catalog = ProofCatalog::new(vec![], [], [], [], &cancel).unwrap();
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
fn dynamic_admission_checks_uncalled_members_and_call_constraints() {
    let (call, contract) = fixture();
    let cancel = CancellationToken::default();
    for mutation in 0..7 {
        let mut call = call.clone();
        let mut changed = contract.clone();
        let self_type = Ty::self_type(call.interface.declaration.clone());
        let key = changed.methods[0].signature.generic_params[0].as_type();
        match mutation {
            0 => changed.methods[0].signature.params[1].ty = Ty::array(Box::new(self_type)),
            1 => changed.methods[0].signature.bounds.push(GenericBound {
                ty: key,
                constraints: vec![NominalTy {
                    declaration: call.interface.declaration.clone(),
                    arguments: vec![self_type],
                    associated_types: BTreeMap::new(),
                }],
            }),
            2 => {
                let mut other = changed.methods[0].clone();
                other.signature.name = "static_member".into();
                other.signature.generic_params.clear();
                other.signature.params.clear();
                other.signature.return_type = Ty::builtin(BuiltinType::I32);
                call.interface
                    .declaration
                    .child(DefinitionKind::Method, &other.signature.name, 0)
                    .unwrap();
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
            _ => unreachable!(),
        }
        let valid = dynamic_interface_valid(
            &[],
            &call.interface,
            &|id| (*id == call.interface.declaration).then_some(&changed),
            &cancel,
        );
        assert_eq!(
            valid.unwrap_or(false),
            matches!(mutation, 3 | 6),
            "mutation {mutation}"
        );
    }
}
