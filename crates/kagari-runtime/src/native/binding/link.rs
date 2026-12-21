//! Match closed imports and member exports to the selected installation.
//! A member uses the call ABI checked here, plus its registered receiver mode
//! and the boundary between enclosing and method arguments.

use super::{
    Adapter, NativeBindings, NativeInvoker, NativeLinkFault, ResultEncoding, callbacks,
    storage::ManagedStorage,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    evidence::Target,
    program::{CompactProgram, CompactTarget, contract::Native},
};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, ids::FunctionRef, jit::InstalledOp,
    layout::storage::PackedEnums,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, substitution::TypeSubstitution},
};

impl NativeBindings {
    // Link still authorizes each import. The same verified product owns
    // physical array layouts in both the offline and installed projection.
    pub(crate) fn offline_scalar(
        &self,
        import: &Native,
        layouts: &PackedEnums,
        dst: u32,
    ) -> Option<InstalledOp> {
        if !import.callbacks.is_empty() || import.result_adapter.is_some() {
            return None;
        }
        let provider = self.providers.get(&import.instance.declaration)?;
        match &provider.adapter {
            Adapter::Exact {
                invoker: NativeInvoker::Scalar(_),
                ..
            } if import.instance.arguments.is_empty() => {}
            Adapter::Array(_) | Adapter::Buffer(_) => {}
            _ => return None,
        }
        let (invoker, encoding) = provider
            .adapter
            .prepare(
                import,
                &import.signature.result,
                false,
                &self.storage,
                layouts,
            )
            .ok()?;
        if !matches!(encoding, ResultEncoding::Direct) {
            return None;
        }
        invoker.scalar_op(dst)
    }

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
        installed: impl Fn(FunctionRef, &ConcreteFunctionIdentity, &Signature) -> bool,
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
            let matches = match (key, target) {
                (Target::Script(expected), CompactTarget::Function(id)) => {
                    // A patch places references to installed slots after its bodies.
                    match program.functions.get(id.index()) {
                        Some(body) => expected == &body.identity && abi == &body.signature,
                        None => installed(id, expected, abi),
                    }
                }
                (Target::Native(expected), CompactTarget::Native(row)) => {
                    let owner = &program.modules[row.owner.index()];
                    let supplied = &owner.native_imports[row.index as usize];
                    expected.importer == owner.identity
                        && expected.instance == supplied.instance
                        && abi == &supplied.signature
                }
                _ => false,
            };
            if !matches {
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
