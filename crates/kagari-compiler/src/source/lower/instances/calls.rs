//! Plan ordinary calls into canonical shared entries when caller types are symbolic.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_common::{identity::table::DefinitionId, span::Span};
use kagari_contract::{callable::shared::SharedCall, types::ConcreteFunctionIdentity};
use kagari_hir::{
    aggregates::traits::MethodDefault,
    callable::AppliedCallSignature,
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
    types::{GenericParameterType, TypeId, TypeSubstitution},
};
use kagari_mir::instruction::{CallTarget, SourceFunctionContract};
use kagari_types::callable::{CallableImplementation, Signature};
use std::slice;

impl InstancePlanner<'_> {
    /// Plan a canonical direct call after substituting the caller's type arguments.
    /// Applied parameter/result facts remain authoritative for native projections.
    pub(crate) fn direct_call(
        &mut self,
        declaration: DefinitionId,
        arguments: &[TypeId],
        application: &AppliedCallSignature,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<CallTarget, MirLoweringError> {
        let arguments = self.arguments(arguments, substitution, span)?;
        let params = self.arguments(&application.params, substitution, span)?;
        let result = self
            .arguments(
                slice::from_ref(&application.return_type),
                substitution,
                span,
            )?
            .remove(0);
        if arguments.iter().any(|ty| !ty.is_concrete()) {
            let signature = Signature {
                params: params.iter().map(|ty| self.encode_type(ty)).collect(),
                result: self.encode_type(&result),
            };
            return Ok(CallTarget::Shared(Box::new(self.shared_call(
                &declaration,
                &arguments,
                signature,
                span,
            )?)));
        }
        if self.native_declaration(&declaration).is_some() {
            let import = self.native_target_import(&declaration, &arguments, span)?;
            if import.signature.params
                != params
                    .iter()
                    .map(|ty| self.encode_type(ty))
                    .collect::<Vec<_>>()
                || import.signature.result != self.encode_type(&result)
            {
                return Err(MirLoweringError::MissingBinding(
                    "checked Native call signature",
                ));
            }
            let mut import = import;
            import.callables = self.native_callables(&mut import, span)?;
            return Ok(CallTarget::Native(Box::new(import)));
        }

        let module = self
            .modules
            .get(&self.module_handle(declaration))
            .ok_or(MirLoweringError::MissingBinding("direct function module"))?;
        if let Some(ResolvedName::Function(id)) = module
            .environment()
            .declarations()
            .definition_target(&declaration)
        {
            let signature = module
                .environment()
                .signatures()
                .function(id)
                .ok_or(MirLoweringError::MissingTypedFunction(id))?;
            if signature.implementation != FunctionImplementation::Script {
                return Err(MirLoweringError::MissingBinding(
                    "unimplemented direct callable",
                ));
            }
        } else if !self
            .catalog
            .default_method(&self.definitions(), &declaration)
            .is_some_and(|(_, method)| method.default == Some(MethodDefault::Script))
        {
            return Err(MirLoweringError::MissingBinding(
                "direct function declaration",
            ));
        }
        if self.module_handle(declaration) == self.owner_handle() {
            Ok(CallTarget::Function(self.enqueue_declaration(
                &declaration,
                arguments,
                span,
            )?))
        } else {
            Ok(CallTarget::SourceFunction(Box::new(
                SourceFunctionContract {
                    declaration,
                    arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
                    params: params
                        .iter()
                        .map(|ty| self.value_type(ty, &Default::default(), span))
                        .collect::<Result<_, _>>()?,
                    return_type: self.value_type(&result, &Default::default(), span)?,
                },
            )))
        }
    }

    pub(crate) fn shared_call(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[TypeId],
        signature: Signature,
        span: Span,
    ) -> Result<SharedCall, MirLoweringError> {
        let invalid = || MirLoweringError::MissingBinding("shared function declaration");
        let module = self
            .modules
            .get(&self.module_handle(*declaration))
            .ok_or_else(invalid)?;
        let (parameters, bounds) = if let Some(ResolvedName::Function(id)) = module
            .environment()
            .declarations()
            .definition_target(declaration)
        {
            let function = module
                .environment()
                .signatures()
                .function(id)
                .ok_or_else(invalid)?;
            (function.generic_params.clone(), function.bounds.clone())
        } else {
            let (implementation, method) = self
                .catalog
                .default_method(&self.definitions(), declaration)
                .ok_or_else(invalid)?;
            match method.default {
                Some(MethodDefault::Script) => {}
                Some(MethodDefault::Native(_))
                    if self.native_declaration(declaration).is_some() => {}
                _ => return Err(invalid()),
            }
            let contract = self.catalog.trait_(&method.owner).ok_or_else(invalid)?;
            let mut parameters = implementation.generic_params.clone();
            parameters.extend_from_slice(&method.generic_params[contract.generic_params.len()..]);
            let mut inherited: TypeSubstitution = contract
                .generic_params
                .iter()
                .cloned()
                .zip(implementation.trait_type.arguments.iter().cloned())
                .collect();
            inherited.insert_receiver(method.owner, implementation.for_type.clone());
            let mut bounds = implementation.bounds.clone();
            for (ty, constraints) in &method.bounds {
                let apply = |ty: &TypeId| {
                    ty.instantiate(&inherited)
                        .with_associated_types(&implementation.trait_type, &implementation.for_type)
                };
                let constraints = constraints
                    .iter()
                    .map(|constraint| {
                        let TypeId::Trait(interface) = apply(&TypeId::Trait(constraint.clone()))
                        else {
                            unreachable!("checked trait bound")
                        };
                        interface
                    })
                    .collect::<Vec<_>>();
                bounds.entry(apply(ty)).or_default().extend(constraints);
            }
            (parameters, bounds)
        };
        if arguments.len() != parameters.len() || arguments.is_empty() {
            return Err(invalid());
        }
        let canonical: Vec<_> = parameters
            .iter()
            .enumerate()
            .map(|(position, parameter)| {
                TypeId::Generic(GenericParameterType {
                    owner: *declaration,
                    position,
                    name: parameter.name.clone(),
                })
            })
            .collect();
        let substitution: TypeSubstitution = parameters
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let evidence = self.bound_evidence(&bounds, &substitution, span)?;
        let (instance, implementation, receiver_access) =
            if self.prepare_native_target(declaration, &canonical, span)? {
                let import = self.native_target_import(declaration, &canonical, span)?;
                (
                    import.instance,
                    CallableImplementation::Native(import.binding),
                    import.receiver_access,
                )
            } else {
                if self.module_handle(*declaration) == self.owner_handle() {
                    self.enqueue_declaration(declaration, canonical, span)?;
                }
                (
                    ConcreteFunctionIdentity {
                        declaration: *declaration,
                        arguments: vec![],
                    },
                    CallableImplementation::Script,
                    None,
                )
            };
        Ok(SharedCall {
            constructions: evidence.constructions,
            receiver_access,
            instance,
            implementation,
            signature,
            operations: evidence.operations,
            arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
        })
    }
}
