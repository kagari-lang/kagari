//! Contract tests for the owning module.

mod identity_display;
mod nominal;

use crate::types::{NamedGenericParam, TyExt, TypeSubstitution};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, references::DefinitionReferenceError},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{
        GenericParam, Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};

#[test]
fn generated_binders_substitute_without_belonging_to_authored_source() {
    let owner = |arity| {
        BinderOwner::Tuple(Box::new(TupleBinder {
            module: ModuleIdentity::single_file("tuple.kgr"),
            protocol: TupleProtocol::PartialEq,
            arity,
            role: TupleBinderRole::Table,
        }))
    };
    let binder = owner(2);
    let selected = Ty::parameter(GenericParam {
        owner: binder.clone(),
        position: 0,
    });
    let other = Ty::parameter(GenericParam {
        owner: owner(3),
        position: 0,
    });
    let portable = Ty::tuple(vec![selected, other.clone()]);

    let parameter = NamedGenericParam {
        identity: GenericParam {
            owner: binder,
            position: 0,
        },
        name: "T".into(),
    };
    let substitution: TypeSubstitution = [(parameter, Ty::builtin(BuiltinType::I32))]
        .into_iter()
        .collect();
    assert_eq!(
        portable.substitute(&substitution),
        Ty::tuple(vec![Ty::builtin(BuiltinType::I32), other]),
    );

    assert_eq!(
        portable.check_resource_limits(&CancellationToken::default()),
        Err(DefinitionReferenceError::InvalidContract),
    );
}
