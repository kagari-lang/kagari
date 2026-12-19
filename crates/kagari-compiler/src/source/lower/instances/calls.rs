//! Plan concrete calls from checked declaration applications.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::{identity::definition::DefinitionId, span::Span};

use kagari_mir::instruction::{CallTarget, SourceFunctionContract};
use kagari_sema::{
    aggregates::traits::MethodDefault, callable::AppliedCallSignature,
    resolver::resolved::ResolvedName, semantic::signatures::FunctionImplementation,
    types::TypeSubstitution,
};
use kagari_types::ty::Ty;
use std::slice;

impl InstancePlanner<'_> {
    /// Plan a direct call after substituting the caller's type arguments.
    /// Applied parameter/result facts remain authoritative for native projections.
    pub(crate) fn direct_call(
        &mut self,
        declaration: DefinitionId,
        arguments: &[Ty],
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
        if !arguments
            .iter()
            .chain(&params)
            .chain([&result])
            .all(Ty::is_concrete)
        {
            return Err(MirLoweringError::MissingBinding(
                "concrete direct call application",
            ));
        }
        if self.native_declaration(&declaration).is_some() {
            let mut import = self.native_target_import(&declaration, &arguments, span)?;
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
            self.complete_native_import(&mut import, span)?;
            return Ok(CallTarget::Native(Box::new(import)));
        }

        let module = self
            .declaration_module(&declaration)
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
            .default_method(&declaration)
            .is_some_and(|(_, method)| method.default == Some(MethodDefault::Script))
        {
            return Err(MirLoweringError::MissingBinding(
                "direct function declaration",
            ));
        }
        if self.owns(&declaration) && !self.installed(&declaration, &arguments)? {
            Ok(CallTarget::Function(self.enqueue_declaration(
                &declaration,
                arguments,
                span,
            )?))
        } else {
            let arguments = arguments
                .iter()
                .map(|ty| self.encode_type(ty))
                .collect::<Vec<_>>();
            if !self.owns(&declaration) {
                self.record_foreign_origin(&declaration, &arguments, span)?;
            }
            Ok(CallTarget::SourceFunction(Box::new(
                SourceFunctionContract {
                    declaration,
                    arguments,
                    params: params
                        .iter()
                        .map(|ty| self.value_type(ty, &Default::default(), span))
                        .collect::<Result<_, _>>()?,
                    return_type: self.value_type(&result, &Default::default(), span)?,
                },
            )))
        }
    }
}
