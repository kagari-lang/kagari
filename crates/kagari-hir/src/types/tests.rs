//! Contract tests for the owning module.

mod identity_display;
mod nominal;

use crate::types::{
    GenericParameterType, TypeId, TypeSubstitution,
    semantic::{lower_type, raise_type},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{
        Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};

#[test]
fn generated_binders_round_trip_and_substitute_without_belonging_to_source() {
    let owner = |arity| {
        BinderOwner::Tuple(Box::new(TupleBinder {
            module: ModuleIdentity::single_file("tuple.kgr"),
            protocol: TupleProtocol::PartialEq,
            arity,
            role: TupleBinderRole::Table,
        }))
    };
    let binder = owner(2);
    let selected = Ty::Parameter {
        owner: binder.clone(),
        position: 0,
    };
    let other = Ty::Parameter {
        owner: owner(3),
        position: 0,
    };
    let portable = Ty::Tuple(vec![selected, other.clone()]);
    let raised = raise_type(&portable);
    assert_eq!(lower_type(&raised), portable);

    let parameter = GenericParameterType {
        owner: binder,
        position: 0,
        name: "T".into(),
    };
    let substitution: TypeSubstitution = [(parameter, TypeId::Builtin(BuiltinType::I32))]
        .into_iter()
        .collect();
    assert_eq!(
        lower_type(&raised.instantiate(&substitution)),
        Ty::Tuple(vec![Ty::Builtin(BuiltinType::I32), other]),
    );

    assert_eq!(
        raised.visit_definition_ids(&mut |_| Ok(()), &CancellationToken::default()),
        Err(DefinitionReferenceError::InvalidContract),
    );
}
