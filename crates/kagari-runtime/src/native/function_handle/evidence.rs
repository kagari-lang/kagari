//! Host preparation selects installed executable evidence, never source specializations.
use crate::{
    Runtime,
    error::RuntimeError,
    frame::types::{
        arguments::{ScopedSignature, TypeArgument},
        compatibility::TypeView,
    },
    module::{ExecutableModule, ModuleKey, dispatch::CallRoute},
    native::{
        binding::NativeResult,
        context::{CallableOwner, LinkedCallable},
        function_handle::PreparedFunction,
    },
};
use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::{instruction::NativeImportId, module::CallableTarget};
use kagari_exec::ids::FunctionRef;
use kagari_types::{callable::Signature, ty::Ty};
use std::{
    slice,
    sync::{Arc, OnceLock},
};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct EvidenceKey {
    owner: ModuleKey,
    target: CallableTarget,
}

/// Checked binding metadata, with no executable lease or environment root.
#[derive(Debug)]
pub(super) struct EntryBinding {
    route: CallRoute,
    signature: Signature,
}

impl EntryBinding {
    pub(super) fn route(&self) -> &CallRoute {
        &self.route
    }

    pub(super) fn prepare(&self, runtime: &mut Runtime) -> NativeResult<PreparedFunction> {
        let selected = runtime.select_call_route(&self.route)?;
        let owner = selected.owner();
        let signature = selected
            .mapping()
            .remap(&self.signature, &Default::default())?;
        let scoped_signature = Arc::new(ScopedSignature {
            params: runtime.resolve_type_arguments(owner, &signature.params)?,
            result: runtime
                .resolve_type_arguments(owner, slice::from_ref(&signature.result))?
                .pop()
                .ok_or_else(missing)?,
        });
        let origin = runtime.selection_origin(owner)?;
        let target = LinkedCallable {
            environment: None,
            scoped_signature: OnceLock::from(scoped_signature),
            owner: CallableOwner::Resolved(owner.clone()),
            target: selected.target(),
            params: signature.params.clone().into_boxed_slice(),
            result: signature.result.clone(),
            primitive: None,
        };
        PreparedFunction::selected(runtime, owner, target, origin, None)
    }
}

pub(super) struct EntryEvidence {
    pub(super) owner: ExecutableModule,
    pub(super) key: EvidenceKey,
    pub(super) signature: Arc<ScopedSignature>,
}

impl EntryEvidence {
    pub(super) fn script(
        runtime: &Runtime,
        owner: &ExecutableModule,
        target: FunctionRef,
    ) -> NativeResult<Self> {
        let function = owner
            .bytecode
            .functions
            .get(target.index())
            .ok_or_else(missing)?;
        let params = (0..usize::from(function.parameter_count))
            .map(|index| {
                function
                    .metadata
                    .semantic
                    .params
                    .get(&index)
                    .cloned()
                    .ok_or_else(missing)
            })
            .collect::<NativeResult<Vec<_>>>()?;
        Self::closed(
            runtime,
            owner,
            CallableTarget::Script(target),
            params,
            function
                .metadata
                .semantic
                .result
                .clone()
                .ok_or_else(missing)?,
        )
    }

    pub(super) fn find(
        runtime: &Runtime,
        root: &ExecutableModule,
        declaration: DefinitionId,
        arguments: &[TypeArgument],
    ) -> NativeResult<Self> {
        let same_arguments = |owner: &ExecutableModule, types: &[Ty]| {
            types.len() == arguments.len()
                && types.iter().zip(arguments).all(|(ty, argument)| {
                    ty.is_concrete()
                        && argument
                            .view(root)
                            .compatible(TypeView::new(ty, owner, None))
                })
        };
        for owner in root.members() {
            for function in &owner.bytecode.functions {
                if !function.identity.as_ref().is_some_and(|identity| {
                    identity.declaration == declaration
                        && same_arguments(&owner, &identity.arguments)
                }) {
                    continue;
                }
                return Self::script(runtime, &owner, function.id);
            }
            for (index, import) in owner.bytecode.native_imports.iter().enumerate() {
                if import.instance.declaration == declaration
                    && same_arguments(&owner, &import.instance.arguments)
                {
                    return Self::closed(
                        runtime,
                        &owner,
                        CallableTarget::Native(NativeImportId::new(index)),
                        import.signature.params.clone(),
                        import.signature.result.clone(),
                    );
                }
            }
        }
        Err(missing())
    }

    fn closed(
        runtime: &Runtime,
        owner: &ExecutableModule,
        target: CallableTarget,
        params: Vec<Ty>,
        result: Ty,
    ) -> NativeResult<Self> {
        let signature = Arc::new(ScopedSignature {
            params: runtime.resolve_type_arguments(owner, &params)?,
            result: runtime
                .resolve_type_arguments(owner, slice::from_ref(&result))?
                .pop()
                .ok_or_else(missing)?,
        });
        Ok(Self {
            owner: owner.clone(),
            key: EvidenceKey {
                owner: owner.key(),
                target,
            },
            signature,
        })
    }

    pub(super) fn bind(&self) -> NativeResult<EntryBinding> {
        Ok(EntryBinding {
            route: self.owner.bind_call_route(self.key.target)?,
            signature: Signature {
                params: self
                    .signature
                    .params
                    .iter()
                    .map(|argument| argument.ty().clone())
                    .collect(),
                result: self.signature.result.ty().clone(),
            },
        })
    }
}

fn missing() -> RuntimeError {
    RuntimeError::module_validation("function application has no checked executable evidence")
}
