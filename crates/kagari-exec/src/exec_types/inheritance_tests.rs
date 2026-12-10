use crate::declarations::TraitDef;
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::ty::{NominalTy, Ty, TyKind, inheritance::*, substitution::TypeTransformError};
use std::collections::BTreeMap;
use {
    crate::exec_types::{PublicItem, TraitContract, trait_contract},
    kagari_types::{language::Protocol, scalar::BuiltinType, ty::GenericParam},
};

fn id(name: &str) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::single_file("inheritance.kgr")).unwrap();
    root.child(DefinitionKind::Trait, name, 0).unwrap()
}

fn applied(owner: &DefinitionId, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration: owner.clone(),
        arguments,
        associated_types: BTreeMap::new(),
    }
}

fn contract(owner: &DefinitionId, arity: usize, parents: Vec<NominalTy>) -> TraitDef {
    TraitDef {
        conversion_adapter: None,
        name: owner.name().unwrap().to_owned(),
        generic_params: (0..arity)
            .map(|position| GenericParam {
                owner: owner.into(),
                position,
            })
            .collect(),
        bounds: vec![],
        methods: vec![],
        associated_consts: vec![],
        associated_types: vec![],
        supertraits: parents,
    }
}

#[test]
fn applied_ancestry_substitutes_outputs_parameters_and_receiver_before_deduplicating() {
    let derived = id("Derived");
    let left = id("Left");
    let right = id("Right");
    let base = id("Base");
    let item = derived
        .child(DefinitionKind::AssociatedType, "Item", 0)
        .unwrap();
    let parameter = Ty::parameter(GenericParam {
        owner: (&derived).into(),
        position: 0,
    });
    let mut root = applied(&derived, vec![Ty::builtin(BuiltinType::I32)]);
    root.associated_types
        .insert(item.clone(), Ty::builtin(BuiltinType::Bool));
    let projection = Ty::new(TyKind::Projection {
        receiver: Box::new(Ty::self_type(derived.clone())),
        interface: Box::new(applied(&derived, vec![parameter.clone()])),
        member: item,
        arguments: vec![],
    });
    let receiver = Ty::builtin(BuiltinType::String);
    let input = Ty::tuple(vec![parameter, projection, Ty::self_type(derived.clone())]);
    let records: BTreeMap<_, _> = [
        (
            derived.clone(),
            contract(
                &derived,
                1,
                vec![
                    applied(&left, vec![input.clone()]),
                    applied(&right, vec![input]),
                ],
            ),
        ),
        (
            left.clone(),
            contract(
                &left,
                1,
                vec![applied(
                    &base,
                    vec![Ty::parameter(GenericParam {
                        owner: (&left).into(),
                        position: 0,
                    })],
                )],
            ),
        ),
        (
            right.clone(),
            contract(
                &right,
                1,
                vec![applied(
                    &base,
                    vec![Ty::parameter(GenericParam {
                        owner: (&right).into(),
                        position: 0,
                    })],
                )],
            ),
        ),
        (base.clone(), contract(&base, 1, vec![])),
    ]
    .into();
    let closure = trait_closure(&root, &receiver, &CancellationToken::default(), &|id| {
        records.get(id).map(TraitDef::ancestry)
    })
    .unwrap();
    assert_eq!(closure.len(), 4);
    assert_eq!(
        closure[2],
        applied(
            &base,
            vec![Ty::tuple(vec![
                Ty::builtin(BuiltinType::I32),
                Ty::builtin(BuiltinType::Bool),
                receiver
            ])]
        )
    );
}

#[test]
fn ancestry_rejects_expanding_cycles_missing_contracts_and_wrong_arity() {
    let recursive = id("Recursive");
    let root = applied(&recursive, vec![Ty::builtin(BuiltinType::I32)]);
    let record = contract(
        &recursive,
        1,
        vec![applied(
            &recursive,
            vec![Ty::array(Box::new(Ty::parameter(GenericParam {
                owner: (&recursive).into(),
                position: 0,
            })))],
        )],
    );
    let receiver = Ty::self_type(recursive.clone());
    assert_eq!(
        trait_closure(&root, &receiver, &CancellationToken::default(), &|_| Some(
            record.ancestry()
        )),
        Err(TypeTransformError::LimitExceeded)
    );
    assert_eq!(
        trait_closure(&root, &receiver, &CancellationToken::default(), &|_| None),
        Err(TypeTransformError::InvalidContract)
    );
    assert_eq!(
        trait_closure(
            &applied(&recursive, vec![]),
            &receiver,
            &CancellationToken::default(),
            &|_| Some(record.ancestry())
        ),
        Err(TypeTransformError::InvalidContract)
    );
}

#[test]
fn standard_ids_require_carried_contracts_and_obey_cancellation() {
    for kind in Protocol::ALL {
        let owner = kind.definition();
        let root = applied(&owner, vec![]);
        assert_eq!(
            trait_closure(
                &root,
                &Ty::self_type(owner.clone()),
                &CancellationToken::default(),
                &|_| None
            ),
            Err(TypeTransformError::InvalidContract),
            "{}",
            kind.name()
        );
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert_eq!(
            trait_closure(&root, &Ty::self_type(owner), &cancel, &|_| None),
            Err(TypeTransformError::Cancelled)
        );
    }
}

#[test]
fn executable_trait_lookup_requires_exact_owner_and_declaration_identity() {
    let owner = id("Read");
    let record = contract(&owner, 0, vec![]);
    let public = [PublicItem::Trait(record.clone())];
    assert_eq!(
        trait_contract(
            &ModuleIdentity::single_file("inheritance.kgr"),
            &public,
            &[],
            &owner
        ),
        Some(&record)
    );
    let private = [TraitContract {
        declaration: owner.clone(),
        abi: record.clone(),
    }];
    assert_eq!(
        trait_contract(
            &ModuleIdentity::single_file("inheritance.kgr"),
            &[],
            &private,
            &owner
        ),
        Some(&record)
    );
    let foreign = DefinitionId::root(ModuleIdentity::single_file("other.kgr"))
        .unwrap()
        .child(DefinitionKind::Trait, "Read", 0)
        .unwrap();
    assert!(
        trait_contract(
            &ModuleIdentity::single_file("inheritance.kgr"),
            &public,
            &private,
            &foreign
        )
        .is_none()
    );
    let repeated = owner
        .parent()
        .unwrap()
        .child(DefinitionKind::Trait, "Read", 1)
        .unwrap();
    assert!(
        trait_contract(
            &ModuleIdentity::single_file("inheritance.kgr"),
            &public,
            &private,
            &repeated
        )
        .is_none()
    );
    let standard = Protocol::PartialEq.definition();
    assert!(trait_contract(standard.module(), &[], &[], &standard).is_none());
}
