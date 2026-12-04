//! Host preparation selects installed executable evidence, never source specializations.
use crate::{
    Runtime,
    error::RuntimeError,
    execution_metadata::managed::sources::MetadataSource,
    frame::types::{
        arguments::{ScopedSignature, TypeArgument},
        compatibility::TypeView,
    },
    module::{ExecutableModule, ModuleKey, dispatch::CallRoute},
    native::{
        binding::NativeResult,
        context::{CallableOwner, LinkedCallable},
        conversion::context::ConversionContext,
        function_handle::PreparedFunction,
    },
};
use kagari_bytecode::{
    instruction::{BytecodeInstruction, CallTarget, NativeImportId},
    module::CallableTarget,
};
use kagari_common::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_contract::{callable::shared::SharedCall, ids::FunctionRef};
use kagari_types::{callable::Signature, ty::Ty};
use std::{
    slice,
    sync::{Arc, OnceLock},
};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct EvidenceKey {
    owner: ModuleKey,
    target: CallableTarget,
    shared: Option<(ModuleKey, FunctionRef, usize)>,
}

/// Checked binding metadata, with no executable lease or environment root.
#[derive(Debug)]
pub(super) struct EntryBinding {
    route: CallRoute,
    signature: Signature,
    shared: Option<SharedEntryWitness>,
}

#[derive(Debug)]
struct SharedEntryWitness {
    carrier: ModuleIdentity,
    contract: SharedCall,
}

impl EntryBinding {
    pub(super) fn route(&self) -> &CallRoute {
        &self.route
    }

    pub(super) fn prepare(&self, runtime: &mut Runtime) -> NativeResult<PreparedFunction> {
        let selected = runtime.select_call_route(&self.route)?;
        let owner = selected.owner();
        let shared = self
            .shared
            .as_ref()
            .map(|witness| -> NativeResult<_> {
                // The route's original publication also owns the witness, but
                // only the carrier member admits its caller-side types and proofs.
                let carrier = owner
                    .members()
                    .find(|member| member.bytecode.identity == witness.carrier)
                    .ok_or_else(|| {
                        RuntimeError::module_validation("missing shared call witness carrier")
                    })?;
                let contract = selected
                    .mapping()
                    .remap(&witness.contract, &Default::default())?;
                Ok((carrier, contract))
            })
            .transpose()?;
        let (scope, signature) = match &shared {
            Some((carrier, contract)) => (carrier, contract.signature.clone()),
            None => (
                owner,
                selected
                    .mapping()
                    .remap(&self.signature, &Default::default())?,
            ),
        };
        let scoped_signature = Arc::new(ScopedSignature {
            params: runtime.resolve_type_arguments(scope, &signature.params)?,
            result: runtime
                .resolve_type_arguments(scope, slice::from_ref(&signature.result))?
                .pop()
                .ok_or_else(missing)?,
        });
        let origin = runtime.selection_origin(owner)?;
        let (environment, environment_root) = match &shared {
            Some((carrier, contract)) => {
                let mut conversion = ConversionContext::new(runtime, owner)?;
                let execution = conversion.execution_id()?;
                let mut protected = vec![MetadataSource::Revision {
                    owner,
                    source: origin,
                }];
                let environment = conversion
                    .runtime_mut()
                    .prepare_selected_shared_environment(
                        execution,
                        carrier,
                        None,
                        &selected,
                        contract,
                        &mut protected,
                    )?;
                let root = conversion.runtime_mut().retain_environment(&environment)?;
                (Some(environment.facts().clone()), Some(root))
            }
            None => (None, None),
        };
        let target = LinkedCallable {
            environment,
            scoped_signature: OnceLock::from(scoped_signature),
            owner: CallableOwner::Resolved(owner.clone()),
            target: selected.target(),
            params: signature.params.clone().into_boxed_slice(),
            result: signature.result.clone(),
            primitive: None,
        };
        PreparedFunction::selected(runtime, owner, target, origin, environment_root)
    }
}

pub(super) struct EntryEvidence {
    pub(super) owner: ExecutableModule,
    pub(super) key: EvidenceKey,
    pub(super) signature: Arc<ScopedSignature>,
    shared: Option<(ExecutableModule, SharedCall)>,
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
                if function.metadata.semantic.generic.is_some()
                    || !function.identity.as_ref().is_some_and(|identity| {
                        identity.declaration == declaration
                            && same_arguments(&owner, &identity.arguments)
                    })
                {
                    continue;
                }
                return Self::script(runtime, &owner, function.id);
            }
            for (index, import) in owner.bytecode.native_imports.iter().enumerate() {
                if import.generic.is_none()
                    && import.instance.declaration == declaration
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
        // A shared body alone proves no particular application. A closed call
        // witness supplies its types, required operations and exact target.
        for carrier in root.members() {
            for function in &carrier.bytecode.functions {
                if function.metadata.semantic.generic.is_some() {
                    continue;
                }
                for (offset, instruction) in function.instructions.iter().enumerate() {
                    let BytecodeInstruction::Call {
                        callee:
                            CallTarget::Shared {
                                module,
                                target,
                                contract,
                            },
                        ..
                    } = instruction
                    else {
                        continue;
                    };
                    if contract.instance.declaration != declaration
                        || !same_arguments(&carrier, &contract.arguments)
                    {
                        continue;
                    }
                    let owner = carrier.member(*module).ok_or_else(missing)?;
                    let signature = Arc::new(ScopedSignature {
                        params: runtime
                            .resolve_type_arguments(&carrier, &contract.signature.params)?,
                        result: runtime
                            .resolve_type_arguments(
                                &carrier,
                                slice::from_ref(&contract.signature.result),
                            )?
                            .pop()
                            .ok_or_else(missing)?,
                    });
                    return Ok(Self {
                        key: EvidenceKey {
                            owner: owner.key(),
                            target: *target,
                            shared: Some((carrier.key(), function.id, offset)),
                        },
                        owner,
                        signature,

                        shared: Some((carrier.clone(), contract.as_ref().clone())),
                    });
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
                shared: None,
            },
            signature,
            shared: None,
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
            shared: self
                .shared
                .as_ref()
                .map(|(carrier, contract)| SharedEntryWitness {
                    carrier: carrier.bytecode.identity.clone(),
                    contract: contract.clone(),
                }),
        })
    }
}

fn missing() -> RuntimeError {
    RuntimeError::module_validation("function application has no checked executable evidence")
}
