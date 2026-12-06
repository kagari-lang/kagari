//! Selected native callbacks must have a matching concrete executable target.
use crate::module::BytecodeModule;
use kagari_exec::{
    abi::representation::semantic_representation,
    call_contracts::{construction::evidence::ConstructionWitness, evidence::EvidenceRef},
    declarations::callable::CallableImplementation,
    native_import::{
        callables::{NativeCallableApplication, NativeCallableOrigin},
        foundation::FoundationNative,
    },
};

pub(super) fn evidence_valid(
    operations: &[NativeCallableApplication],
    constructions: &[ConstructionWitness],
    closure: &[&BytecodeModule],
) -> bool {
    operations
        .iter()
        .chain(
            constructions
                .iter()
                .flat_map(|witness| EvidenceRef::Construction(witness).operations()),
        )
        .all(|operation| target_valid(operation, closure))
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
