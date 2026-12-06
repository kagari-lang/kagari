//! Foreign table-slot obligations independent of source call reachability.
use crate::source::{
    admission::CheckedModule,
    program::{SourceProgramError, update_requests::RequestQueue},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication};
use kagari_mir::program::{ProgramError, ProgramErrorKind};
use kagari_sema::{resolver::resolved::ResolvedName, semantic::signatures::FunctionImplementation};
use kagari_types::ty::GenericParam;

pub(super) struct ForeignInterfaces<'a> {
    pub modules: &'a [CheckedModule<'a>],
    pub root: &'a ModuleIdentity,
    pub cancel: &'a CancellationToken,
}

impl ForeignInterfaces<'_> {
    pub fn request(
        &self,
        caller: &ModuleIdentity,
        instance: &InterfaceTableApplication,
        requests: &mut RequestQueue,
    ) -> Result<(), SourceProgramError> {
        let root = self.root;
        let Some(implementation) = instance.key.authored() else {
            return Ok(());
        };
        let arguments = &instance.arguments;
        if arguments.is_empty() || implementation.module() == caller {
            return Ok(());
        }
        self.cancel.check().map_err(|_| ProgramError {
            module: Box::new(root.clone()),
            kind: ProgramErrorKind::Cancelled,
        })?;
        let owner = self
            .modules
            .iter()
            .find(|module| module.source().module_identity() == implementation.module())
            .ok_or_else(|| ProgramError {
                module: Box::new(root.clone()),
                kind: ProgramErrorKind::InterfaceContract(implementation.clone()),
            })?;
        let catalog = owner
            .environment()
            .aggregates()
            .scope(self.cancel)
            .map_err(|_| ProgramError {
                module: Box::new(root.clone()),
                kind: ProgramErrorKind::Cancelled,
            })?;
        let signature = catalog
            .implementation_signature(implementation)
            .ok_or_else(|| ProgramError {
                module: Box::new(root.clone()),
                kind: ProgramErrorKind::InterfaceContract(implementation.clone()),
            })?;
        let contract = catalog.trait_(&signature.trait_type.declaration);
        for method in catalog.implementation_methods(signature) {
            if contract.is_some_and(|contract| {
                contract.methods.iter().any(|required| {
                    required.id.name() == method.name()
                        && required.id.kind() == method.kind()
                        && required.id.occurrence() == method.occurrence()
                        && required.generic_params.len() > contract.generic_params.len()
                        && required
                            .params
                            .first()
                            .is_none_or(|parameter| parameter.name != "self")
                })
            }) {
                // Static generic methods do not occupy an interface receiver slot.
                continue;
            }
            // A table can expose methods whose additional bounds are proved
            // only at a call site. Keep their receiver binders in a shared
            // native entry rather than demanding an uncallable specialization.
            let conditional = owner
                .environment()
                .declarations()
                .definition_target(&method)
                .and_then(|target| match target {
                    ResolvedName::Function(id) => owner
                        .environment()
                        .signatures()
                        .functions()
                        .iter()
                        .find(|f| f.id == id),
                    _ => None,
                })
                .is_some_and(|function| {
                    matches!(function.implementation, FunctionImplementation::Native)
                        && function.bounds.iter().any(|(ty, constraints)| {
                            constraints.iter().any(|constraint| {
                                !signature
                                    .bounds
                                    .get(ty)
                                    .is_some_and(|assumed| assumed.contains(constraint))
                            })
                        })
                });
            let instance = ConcreteFunctionIdentity {
                generated: None,
                declaration: method.clone(),
                arguments: if conditional {
                    arguments
                        .iter()
                        .enumerate()
                        .map(|(position, _)| {
                            GenericParam {
                                owner: (&method).into(),
                                position,
                            }
                            .as_type()
                        })
                        .collect()
                } else {
                    arguments.clone()
                },
            };
            requests
                .function(instance)
                .map_err(|error| SourceProgramError::Lowering {
                    module: Box::new(root.clone()),
                    error,
                })?;
        }
        Ok(())
    }
}
