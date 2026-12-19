use super::*;
use crate::{
    declarations::{
        FnDecl,
        applications::ApplicationValidator,
        callable::{CallableImplementation, MethodPolicy},
        schema::operation_trait_shape_valid,
    },
    exec_types::applications::{validate_function, validate_types},
};
use kagari_base::identity::ModuleIdentity;
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::{Protocol, binding},
    scalar::BuiltinType,
    ty::{GenericBound, Ty, TyKind},
};
use std::collections::BTreeMap;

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
        interface: NominalTy {
            declaration: owner,
            arguments: vec![Ty::builtin(BuiltinType::I32)],
            associated_types: BTreeMap::new(),
        },
        method_slot: 0,
    };
    (call, contract)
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
    for mutation in 1..4 {
        let mut bad = call.clone();
        match mutation {
            1 => bad.interface.arguments.clear(),
            2 => bad.method_slot = 9,
            _ => {
                bad.interface.declaration =
                    id("generic-interface.kgr", DefinitionKind::Trait, "Other")
            }
        }
        assert!(
            slot_template(&bad.interface, &contract, bad.method_slot as usize, &cancel).is_err()
        );
    }
    let mut bad = contract.clone();
    bad.methods[0].signature.return_type = Ty::self_type(call.interface.declaration.clone());
    assert_eq!(
        dynamic_interface_valid(&[], &call.interface, &|_| Some(&bad), &cancel),
        Ok(false)
    );
}

#[test]
fn dynamic_value_checks_uncalled_generic_members_but_a_bound_does_not() {
    let (call, mut parent) = fixture();
    let cancel = CancellationToken::default();
    let validate = |parent: &TraitDef, application: &NominalTy| {
        let validator = ApplicationValidator::new(
            &cancel,
            |id| (id == &call.interface.declaration).then_some(parent),
            |_| None,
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

    let mut uncalled = parent.methods[0].clone();
    uncalled.signature.name = "uncalled".into();
    uncalled.signature.generic_params =
        vec![method_parameter(&call.interface.declaration, "uncalled")];
    parent.methods.push(uncalled);
    assert_eq!(
        validate(&parent, &call.interface),
        Err(TypeTransformError::InvalidContract)
    );
}

#[test]
fn iterable_dispatch_checks_the_selected_cursor_slot_without_solving_bounds() {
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
    let lookup = |id: &DefinitionId| {
        if id == &iterator {
            Some(&next)
        } else if id == &iterable {
            Some(&contract)
        } else {
            None
        }
    };
    let scalar = Ty::builtin(BuiltinType::I32);
    let applied_iterator = Ty::interface(cursor(scalar.clone()));
    call.interface = NominalTy {
        associated_types: [(item, scalar), (iter.clone(), applied_iterator.clone())].into(),
        ..application(&iterable)
    };
    assert_eq!(
        slot_template(
            &call.interface,
            &contract,
            call.method_slot as usize,
            &cancel
        )
        .unwrap()
        .result,
        applied_iterator
    );
    let validator = ApplicationValidator::new(&cancel, lookup, |_| None);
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
    assert_eq!(field(&call.interface), Ok(()));
    assert_eq!(
        slot_template(
            &call.interface,
            &contract,
            call.method_slot as usize,
            &cancel
        )
        .unwrap()
        .result,
        Ty::interface(cursor(Ty::builtin(BuiltinType::Bool)))
    );
    call.interface.associated_types.remove(&iter);
    assert_eq!(
        dynamic_interface_valid(&[], &call.interface, &lookup, &cancel),
        Ok(false)
    );
    assert!(matches!(
        slot_template(
            &call.interface,
            &contract,
            call.method_slot as usize,
            &cancel
        ),
        Err(TypeTransformError::InvalidContract)
    ));
}

#[test]
fn dynamic_admission_checks_member_abi_independently_of_source_predicates() {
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
            &cancel,
        );
        assert_eq!(
            valid.unwrap(),
            !matches!(mutation, 0 | 2),
            "mutation {mutation}"
        );
    }
}
