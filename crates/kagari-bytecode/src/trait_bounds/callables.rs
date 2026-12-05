//! Selected native callbacks must have a matching concrete executable target.
use crate::module::BytecodeModule;
use kagari_exec::{
    abi::representation::semantic_representation,
    call_contracts::witness::OperationWitness,
    declarations::callable::CallableImplementation,
    native_import::{
        callables::{NativeCallableApplication, NativeCallableOrigin},
        foundation::FoundationNative,
    },
};

pub(super) fn witness_valid(operation: &OperationWitness, closure: &[&BytecodeModule]) -> bool {
    operation
        .walk()
        .all(|operation| witness_target_valid(operation, closure))
}

fn witness_target_valid(operation: &OperationWitness, closure: &[&BytecodeModule]) -> bool {
    match operation {
        OperationWitness::SharedAdapter(adapter) => {
            let Some((body, required, signature)) = adapter.template() else {
                return false;
            };
            closure
                .iter()
                .find(|owner| adapter.call.instance.module() == &owner.identity)
                .and_then(|owner| {
                    owner
                        .functions
                        .iter()
                        .find(|function| function.identity.as_ref() == Some(&adapter.call.instance))
                })
                .is_some_and(|function| {
                    let semantic = &function.metadata.semantic;
                    semantic.generic.as_ref() == Some(&body)
                        && semantic.protocol_adapter.as_ref() == Some(&required)
                        && semantic.params.len() == signature.params.len()
                        && signature
                            .params
                            .iter()
                            .enumerate()
                            .all(|(index, ty)| semantic.params.get(&index) == Some(ty))
                        && semantic.result.as_ref() == Some(&signature.result)
                })
        }
        OperationWitness::Forward(_) => true,
        OperationWitness::Selected(call) => target_valid(call, closure),
        OperationWitness::SharedMethod(selected) => closure
            .iter()
            .find(|owner| selected.implementation.key.module() == &owner.identity)
            .is_some_and(|owner| {
                owner.interface_tables.iter().any(|table| {
                    table.key == selected.implementation.key
                        && if selected
                            .implementation
                            .arguments
                            .iter()
                            .any(|ty| !ty.is_concrete())
                        {
                            table.arguments.iter().any(|ty| !ty.is_concrete())
                        } else {
                            table.arguments == selected.implementation.arguments
                        }
                        && table
                            .methods
                            .iter()
                            .any(|slot| slot.method == selected.requirement.member)
                })
            }),
    }
}

pub(super) fn target_valid(call: &NativeCallableApplication, closure: &[&BytecodeModule]) -> bool {
    let Some(owner) = closure
        .iter()
        .find(|owner| call.instance.module() == &owner.identity)
    else {
        return false;
    };
    match &call.implementation {
        CallableImplementation::Script => owner
            .functions
            .iter()
            .find(|function| function.identity.as_ref() == Some(&call.instance))
            .is_some_and(|function| {
                (match call.origin {
                    NativeCallableOrigin::Implementation => {
                        function.metadata.semantic.protocol_adapter.is_none()
                    }
                    NativeCallableOrigin::ProtocolAdapter => {
                        function.metadata.semantic.protocol_adapter.as_ref()
                            == Some(&call.requirement)
                    }
                }) && function.metadata.params.len() == call.signature.params.len()
                    && function
                        .metadata
                        .params
                        .iter()
                        .zip(&call.signature.params)
                        .all(|(physical, semantic)| *physical == semantic_representation(semantic))
                    && function.metadata.return_type
                        == semantic_representation(&call.signature.result)
                    && function.metadata.semantic.params.len() == call.signature.params.len()
                    && call.signature.params.iter().enumerate().all(|(index, ty)| {
                        function.metadata.semantic.params.get(&index) == Some(ty)
                    })
                    && function.metadata.semantic.result.as_ref() == Some(&call.signature.result)
            }),
        CallableImplementation::Native(binding) => owner.native_imports.iter().any(|import| {
            FoundationNative::for_id(binding).is_none()
                && import.instance == call.instance
                && &import.binding == binding
                && import.signature == call.signature
        }),
        CallableImplementation::Required => false,
    }
}
