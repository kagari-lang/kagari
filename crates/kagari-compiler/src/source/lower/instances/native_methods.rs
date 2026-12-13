//! Plan explicit Native methods using their checked declaration contracts.
use crate::source::lower::{
    MirLoweringError,
    instances::{
        InstancePlanner,
        methods::{MethodOperation, MethodPlan},
    },
};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_mir::instruction::CallTarget;
use kagari_sema::callable::AppliedCallSignature;
use kagari_types::ty::Ty;

impl InstancePlanner<'_> {
    pub(super) fn native_implementation_plan(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        receiver: &Ty,
        signature: &AppliedCallSignature,
        span: Span,
    ) -> Result<MethodPlan, MirLoweringError> {
        let mut import = self.native_target_import(declaration, arguments, span)?;
        let has_receiver = self
            .native_declaration(declaration)
            .and_then(|declaration| declaration.function.signature.params.first())
            .is_some_and(|parameter| parameter.name == "self");
        if import.signature.result != self.encode_type(&signature.return_type)
            || import.signature.params
                != signature
                    .params
                    .iter()
                    .map(|parameter| self.encode_type(parameter))
                    .collect::<Vec<_>>()
            || (has_receiver
                && import
                    .signature
                    .params
                    .first()
                    .is_none_or(|param| *param != self.encode_type(receiver)))
        {
            return Err(MirLoweringError::MissingBinding(
                "applied Native method signature",
            ));
        }
        self.complete_native_import(&mut import, span)?;
        Ok(MethodPlan {
            result: signature.return_type.clone(),
            operation: MethodOperation::Call(CallTarget::Native(Box::new(import))),
        })
    }
}
