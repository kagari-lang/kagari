//! Match closed imports and member exports to the selected installation.
//! A member uses the call ABI checked here, plus its registered receiver mode
//! and the boundary between enclosing and method arguments.

use super::{
    NativeBindings, NativeInvoker, NativeLinkFault, ResultEncoding, callbacks,
    storage::ManagedStorage,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::program::{CompactProgram, CompactTarget, contract::Native};
use kagari_exec::layout::storage::PackedEnums;
use kagari_types::ty::{Ty, substitution::TypeSubstitution};

impl NativeBindings {
    pub(crate) fn permits_member(
        &self,
        binding: &DefinitionId,
        method_arity: usize,
        has_receiver: bool,
    ) -> bool {
        let Some(provider) = self.providers.get(binding) else {
            return false;
        };
        let registered = &provider.authorized;
        let signature = &registered.function.signature;
        registered.declaration.kind() == Some(DefinitionKind::Method)
            && signature.params.first().is_some_and(|p| p.name == "self") == has_receiver
            && signature
                .generic_params
                .iter()
                .filter(|p| p.owner.authored() == Some(&registered.declaration))
                .count()
                == method_arity
    }

    pub(crate) fn link(
        bindings: Option<&Self>,
        program: &CompactProgram,
        import: &Native,
        storage: &ManagedStorage,
        packed_enums: &PackedEnums,
        cancel: &CancellationToken,
    ) -> Result<(NativeInvoker, ResultEncoding), NativeLinkFault> {
        let provider = bindings
            .and_then(|bindings| bindings.providers.get(&import.instance.declaration))
            .ok_or(NativeLinkFault::Missing)?;
        let authorized = &provider.authorized;
        let function = &authorized.function;
        let signature = &function.signature;
        let expected = callbacks(&provider.adapter);
        if signature.generic_params.len() != import.instance.arguments.len()
            || signature.params.len() != import.signature.params.len()
            || import.receiver_access != function.method_policy.receiver_access
            || expected.len() != import.callbacks.len()
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in signature
            .generic_params
            .iter()
            .zip(&import.instance.arguments)
        {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        let apply = |ty: &Ty| {
            substitution
                .apply(ty, cancel)
                .map_err(|_| NativeLinkFault::Mismatch)
        };
        if apply(&signature.return_type)? != import.signature.result {
            return Err(NativeLinkFault::Mismatch);
        }
        for (param, actual) in signature.params.iter().zip(&import.signature.params) {
            if apply(&param.ty)? != *actual {
                return Err(NativeLinkFault::Mismatch);
            }
        }
        for ((key, abi), &target) in expected.iter().zip(&import.callbacks) {
            let supplied = match target {
                CompactTarget::Function(id) => &program.functions[id.index()].signature,
                CompactTarget::Native(row) => {
                    &program.modules[row.owner.index()].native_imports[row.index as usize].signature
                }
            };
            if abi != supplied || program.target(target).as_ref() != Some(key) {
                return Err(NativeLinkFault::Mismatch);
            }
        }
        let result = match (&authorized.concrete_result, import.result_adapter) {
            (None, None) => &import.signature.result,
            (Some(receiver), Some(row)) => {
                let (_, table) = program.dispatch(row).ok_or(NativeLinkFault::Mismatch)?;
                if apply(receiver)? != table.receiver {
                    return Err(NativeLinkFault::Mismatch);
                }
                &table.receiver
            }
            _ => return Err(NativeLinkFault::Mismatch),
        };
        provider.adapter.prepare(
            import,
            result,
            function.host_policy.is_some(),
            storage,
            packed_enums,
        )
    }
}
