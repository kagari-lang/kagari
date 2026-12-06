use crate::verify::interface_arguments_valid;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::exec_types::InterfaceTableApplication;
use kagari_types::ty::{
    GenericParam, Ty,
    binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
};

#[test]
fn symbolic_bridge_arguments_require_the_exact_table_binder() {
    let module = ModuleIdentity::single_file("bridges");
    let declaration = DefinitionId::root(module.clone())
        .unwrap()
        .child(DefinitionKind::Impl, "", 0)
        .unwrap();
    let binder = |role| {
        BinderOwner::Tuple(Box::new(TupleBinder {
            module: module.clone(),
            protocol: TupleProtocol::Hash,
            arity: 2,
            role,
        }))
    };
    let generic_params: Vec<_> = (0..2)
        .map(|position| GenericParam {
            owner: binder(TupleBinderRole::Table),
            position,
        })
        .collect();
    let mut application = InterfaceTableApplication {
        key: declaration.into(),
        arguments: generic_params.iter().map(GenericParam::as_type).collect(),
    };
    let bridge_parameters = Some(generic_params.as_slice());
    assert!(interface_arguments_valid(&application, bridge_parameters));
    assert!(!interface_arguments_valid(&application, None));
    application.arguments.swap(0, 1);
    assert!(!interface_arguments_valid(&application, bridge_parameters));
    application.arguments.swap(0, 1);
    for owner in [
        application.key.authored().unwrap().into(),
        binder(TupleBinderRole::Helper),
    ] {
        application.arguments[0] = Ty::parameter(GenericParam { owner, position: 0 });
        assert!(!interface_arguments_valid(&application, bridge_parameters));
    }
}
