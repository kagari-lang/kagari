//! Closed fixture operations for testing managed graph admission independently of lowering.
use crate::{
    Runtime, execution_metadata::operation::BoundOperation, frame::types::compatibility::TypeView,
    module::ExecutableModule,
};
use kagari_bytecode::module::CallableTarget;
use kagari_exec::exec_types::{self, PublicItem};
use kagari_types::{
    callable::Signature, language::operation::NativeCallableRequirement, ty::TyKind,
};
use std::sync::Arc;

pub(crate) fn closed_table_operations(
    runtime: &Runtime,
    owner: &ExecutableModule,
    index: usize,
) -> Vec<BoundOperation> {
    let table = &owner.bytecode.interface_tables[index];
    let abi = owner
        .bytecode
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(abi) if abi.key == table.key => Some(abi),
            _ => None,
        })
        .expect("fixture table declaration")
        .instantiate(&table.arguments, &[])
        .expect("closed fixture table");
    let TyKind::Trait(interface) = abi.trait_type.kind() else {
        panic!("fixture interface type");
    };
    let contract = exec_types::trait_contract(
        &owner.bytecode.identity,
        &owner.bytecode.public_items,
        &owner.bytecode.trait_contracts,
        &interface.declaration,
    )
    .expect("fixture trait is local");
    let receiver = runtime
        .resolve_type_arguments(owner, std::slice::from_ref(&abi.for_type))
        .expect("closed fixture receiver");
    let receiver_identity = Arc::new(
        TypeView::new(receiver[0].ty(), owner, None)
            .identity()
            .expect("fixture receiver identity"),
    );
    table
        .methods
        .iter()
        .map(|method| {
            let slot = contract
                .methods
                .iter()
                .position(|declared| Some(declared.signature.name.as_str()) == method.method.name())
                .expect("fixture slot");
            let CallableTarget::Script(id) = method.target else {
                panic!("fixture Script entry");
            };
            let semantic = &owner.bytecode.functions[id.index()].metadata.semantic;
            let requirement = NativeCallableRequirement {
                receiver: abi.for_type.clone(),
                interface: interface.clone(),
                member: method.method.clone(),
                arguments: vec![],
            };
            BoundOperation {
                receiver_identity: receiver_identity.clone(),
                requirement_key: requirement.clone(),
                requirement,
                associated_interface: interface.clone(),
                interface_key: interface.clone(),
                slot: slot as u32,
                owner: owner.clone(),
                target: method.target,
                signature: Signature {
                    params: semantic.params.values().cloned().collect(),
                    result: semantic.result.clone().expect("fixture result"),
                },
            }
        })
        .collect()
}
