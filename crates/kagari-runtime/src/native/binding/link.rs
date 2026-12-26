//! Match closed imports and member exports to the selected installation.
//! A member uses the call ABI checked here, plus its registered receiver mode
//! and the boundary between enclosing and method arguments.

use super::{
    Adapter, NativeBindings, NativeInvoker, NativeLinkFault, ResultEncoding, ScalarPrimitive,
    callbacks, storage::ManagedStorage,
};
use crate::native::array::ArrayOperation;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    evidence::Target,
    program::{CompactProgram, CompactTarget, contract::Native},
};
use kagari_exec::{
    declarations::native::BufferMethod,
    exec_types::ConcreteFunctionIdentity,
    heap::ArrayKind,
    ids::FunctionRef,
    jit::{InstalledOp, Intrinsic, JitSlot},
    layout::storage::StorageLayouts,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, substitution::TypeSubstitution},
};

impl ScalarPrimitive {
    fn lower(self) -> InstalledOp {
        match self {
            Self::Text(query) => InstalledOp::Intrinsic(Intrinsic::Text(query)),
            Self::Character(query) => InstalledOp::Intrinsic(Intrinsic::Character(query)),
            Self::Leaf(leaf) => InstalledOp::Intrinsic(Intrinsic::Scalar(leaf)),
            Self::Numeric(method) => InstalledOp::Intrinsic(Intrinsic::Numeric(method)),
            Self::StringLength | Self::ArrayLength => InstalledOp::Intrinsic(Intrinsic::Length),
            Self::Read(element) => InstalledOp::Read(element),
        }
    }
}

impl NativeInvoker {
    /// Both adapters prove equal layouts. Keep managed slots on the heap
    /// path, and leave zero-width representations to Runtime.
    pub(crate) fn range_move(&self) -> Option<InstalledOp> {
        let (storage, within) = match self {
            Self::Array(array) if matches!(array.operation, ArrayOperation::CopyWithin) => {
                (array.storage, true)
            }
            Self::Buffer(buffer) if buffer.operation == BufferMethod::Copy => {
                (buffer.storage, false)
            }
            _ => return None,
        };
        let element = storage.physical();
        (!matches!(element, ArrayKind::Ref | ArrayKind::Product) && element.width() != 0)
            .then_some(InstalledOp::CopyRange { element, within })
    }

    /// Project only direct scalar replies. Buffer holes and packed enum
    /// carriers need their installed reference or group result instead.
    pub(crate) fn scalar_op(&self) -> Option<InstalledOp> {
        match self {
            Self::Scalar(kind) => Some(kind.lower()),
            Self::Buffer(buffer) => match (buffer.operation, buffer.storage.logical()) {
                (BufferMethod::Capacity, _) => Some(InstalledOp::Intrinsic(Intrinsic::Length)),
                (BufferMethod::Read, kind)
                    if !matches!(
                        kind,
                        ArrayKind::Unit | ArrayKind::Never | ArrayKind::Ref | ArrayKind::Wide
                    ) =>
                {
                    Some(InstalledOp::Read(kind))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

impl NativeBindings {
    // Link still authorizes each import. The same verified product owns
    // physical array layouts in both the offline and installed projection.
    pub(crate) fn offline_op(
        &self,
        import: &Native,
        layouts: &StorageLayouts,
        result: JitSlot,
    ) -> Option<InstalledOp> {
        if !import.callbacks.is_empty() || import.result_adapter.is_some() {
            return None;
        }
        let provider = self.providers.get(&import.instance.declaration)?;
        match &provider.adapter {
            // Offline code retains the checked import, including Core
            // methods whose selected C address is process-local.
            Adapter::Exact {
                invoker: NativeInvoker::Scalar(ScalarPrimitive::Leaf(_)),
                ..
            } => return None,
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
        match result {
            JitSlot::Scalar(_) => invoker.scalar_op(),
            JitSlot::Empty => invoker.range_move(),
            _ => None,
        }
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
        storage_layouts: &StorageLayouts,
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
            storage_layouts,
        )
    }
}
