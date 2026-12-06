use super::*;
use crate::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{
        GenericParam, Ty, TyKind,
        binder::{TupleBinder, TupleBinderRole, TupleProtocol},
    },
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use std::slice;

fn owner(name: &str) -> DefinitionId {
    let root = DefinitionId::root(ModuleIdentity::single_file("substitution.kgr")).unwrap();
    root.child(DefinitionKind::Trait, name, 0).unwrap()
}

fn associated(owner: &DefinitionId, name: &str) -> DefinitionId {
    owner
        .child(DefinitionKind::AssociatedType, name, 0)
        .unwrap()
}

fn parameter(owner: &DefinitionId, position: usize) -> Ty {
    Ty::parameter(GenericParam {
        owner: owner.into(),
        position,
    })
}

#[test]
fn substitutes_one_binder_layer_without_capturing_caller_or_family_parameters() {
    let outer = owner("Outer");
    let family = associated(&outer, "Item");
    let first = parameter(&outer, 0);
    let second = parameter(&outer, 1);
    let local = parameter(&family, 0);
    let value = Ty::builtin(BuiltinType::I32);
    let mut substitution = TypeSubstitution::default();
    substitution.bind(&outer, 0, &second);
    substitution.bind(&outer, 1, &value);
    assert_eq!(
        substitution
            .apply(
                &Ty::tuple(vec![first, second.clone(), local.clone()]),
                &CancellationToken::default()
            )
            .unwrap(),
        Ty::tuple(vec![second, value, local]),
    );
}

#[test]
fn tuple_substitution_selects_one_role_and_keeps_the_callers_binder() {
    let make = |role| GenericParam {
        owner: BinderOwner::Tuple(Box::new(TupleBinder {
            module: ModuleIdentity::single_file("bridge.kgr"),
            protocol: TupleProtocol::Hash,
            arity: 1,
            role,
        })),
        position: 0,
    };
    let helper = make(TupleBinderRole::Helper);
    let table = make(TupleBinderRole::Table);
    let wrapper = make(TupleBinderRole::Wrapper(
        Protocol::Hash
            .definition()
            .child(DefinitionKind::Method, "hash", 0)
            .unwrap(),
    ));
    let table_ty = table.as_type();
    let wrapper_ty = wrapper.as_type();
    let concrete = Ty::builtin(BuiltinType::I32);
    let mut substitution = TypeSubstitution::for_owner(&helper.owner, slice::from_ref(&table_ty));
    substitution.bind(&table.owner, 0, &concrete);
    let input = Ty::tuple(vec![
        make(TupleBinderRole::Helper).as_type(),
        table_ty.clone(),
        wrapper_ty.clone(),
    ]);
    assert_eq!(
        substitution.apply(&input, &CancellationToken::default()),
        Ok(Ty::tuple(vec![
            table_ty.clone(),
            concrete.clone(),
            wrapper_ty.clone()
        ]))
    );
    let contextual = |owner: &BinderOwner, position| substitution.parameter(owner, position);
    assert_eq!(
        substitute_parameters(&input, &contextual, &CancellationToken::default()),
        Ok(Ty::tuple(vec![table_ty, concrete.clone(), wrapper_ty]))
    );
}

#[test]
fn receiver_substitution_preserves_member_and_interface_binder_identity() {
    let outer = owner("Outer");
    let other = owner("Other");
    let value = Ty::builtin(BuiltinType::I32);
    let mut substitution = TypeSubstitution::default();
    substitution.bind_receiver(&outer, &value);
    let input = Ty::tuple(vec![
        Ty::self_type(outer.clone()),
        Ty::self_type(other.clone()),
    ]);
    assert_eq!(
        substitution
            .apply(&input, &CancellationToken::default())
            .unwrap(),
        Ty::tuple(vec![value, Ty::self_type(other.clone())])
    );
}

#[test]
fn substitution_rejects_oversized_replacement_expansion_and_honors_cancellation() {
    let outer = owner("Outer");
    let replacement = Ty::tuple(vec![Ty::builtin(BuiltinType::I32); MAX_TYPE_NODES / 2]);
    let mut substitution = TypeSubstitution::default();
    substitution.bind(&outer, 0, &replacement);
    let input = Ty::tuple(vec![parameter(&outer, 0), parameter(&outer, 0)]);
    assert_eq!(
        substitution.apply(&input, &CancellationToken::default()),
        Err(TypeTransformError::LimitExceeded)
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert_eq!(
        substitution.apply(&parameter(&outer, 0), &cancel),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn substitution_checks_combined_depth_after_inserting_a_replacement() {
    let outer = owner("Outer");
    let mut replacement = Ty::builtin(BuiltinType::I32);
    for _ in 0..MAX_TYPE_DEPTH - 1 {
        replacement = Ty::array(Box::new(replacement));
    }
    let mut substitution = TypeSubstitution::default();
    substitution.bind(&outer, 0, &replacement);
    assert!(
        substitution
            .apply(&parameter(&outer, 0), &CancellationToken::default())
            .is_ok()
    );
    assert_eq!(
        substitution.apply(
            &Ty::array(Box::new(parameter(&outer, 0))),
            &CancellationToken::default()
        ),
        Err(TypeTransformError::LimitExceeded)
    );
}

fn projection(interface: &NominalTy, member: &DefinitionId) -> Ty {
    Ty::new(TyKind::Projection {
        receiver: Box::new(Ty::self_type(interface.declaration.clone())),
        interface: Box::new(interface.clone()),
        member: member.clone(),
        arguments: vec![],
    })
}

#[test]
fn associated_outputs_expand_nested_projections_but_preserve_unrelated_owners() {
    let outer = owner("Outer");
    let item = associated(&outer, "Item");
    let interface = NominalTy {
        declaration: outer,
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let projected = projection(&interface, &item);
    let other = NominalTy {
        declaration: owner("Other"),
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let unrelated = projection(&other, &associated(&other.declaration, "Item"));
    let applied = NominalTy {
        associated_types: [(item, Ty::builtin(BuiltinType::I32))].into(),
        ..interface
    };
    let TyKind::Projection {
        arguments,
        interface,
        member,
        ..
    } = projected.clone().into_kind()
    else {
        unreachable!()
    };
    let other_receiver = Ty::new(TyKind::Projection {
        arguments,
        interface,
        member,
        receiver: Box::new(Ty::parameter(GenericParam {
            owner: owner("source").into(),
            position: 0,
        })),
    });
    let input = Ty::tuple(vec![projected, unrelated.clone(), other_receiver.clone()]);
    assert_eq!(
        resolve_associated_outputs(
            &input,
            &applied,
            &Ty::self_type(applied.declaration.clone()),
            &CancellationToken::default()
        )
        .unwrap(),
        Ty::tuple(vec![
            Ty::builtin(BuiltinType::I32),
            unrelated,
            other_receiver
        ])
    );
}

#[test]
fn associated_output_cycles_fail_instead_of_recursing_indefinitely() {
    let outer = owner("Outer");
    let item = associated(&outer, "Item");
    let mut interface = NominalTy {
        declaration: outer,
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let projected = projection(&interface, &item);
    interface.associated_types.insert(item, projected.clone());
    assert_eq!(
        resolve_associated_outputs(
            &projected,
            &interface,
            &Ty::self_type(interface.declaration.clone()),
            &CancellationToken::default()
        ),
        Err(TypeTransformError::LimitExceeded)
    );
}

#[test]
fn applied_bounds_merge_equal_receivers_and_keep_canonical_order() {
    let outer = owner("Outer");
    let target = Ty::builtin(BuiltinType::I32);
    // Supply the later spelling first to exercise canonical ordering.
    let second = NominalTy {
        declaration: owner("Second"),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let first = NominalTy {
        declaration: owner("First"),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let mut substitution = TypeSubstitution::default();
    substitution.bind(&outer, 0, &target);
    substitution.bind(&outer, 1, &target);
    let actual = substitution
        .apply_bounds(
            &[
                GenericBound {
                    ty: parameter(&outer, 0),
                    constraints: vec![second.clone()],
                },
                GenericBound {
                    ty: parameter(&outer, 1),
                    constraints: vec![first.clone(), second.clone()],
                },
            ],
            &CancellationToken::default(),
        )
        .unwrap();
    assert_eq!(
        actual,
        vec![GenericBound {
            ty: target,
            constraints: vec![first, second]
        }]
    );
}
