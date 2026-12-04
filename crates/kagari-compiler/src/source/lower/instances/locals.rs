//! Named local placement keeps authored identity separate from receiving code.

use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_common::{identity::definition::DefinitionId, span::Span};
use kagari_hir::{resolver::resolved::ResolvedName, types::TypeId};
use kagari_mir::ids::InstanceId;

impl<'a> InstancePlanner<'a> {
    /// Place a callable beside its receiving instance while retaining its authored owner.
    pub(in crate::source::lower) fn enqueue_local_function_value(
        &mut self,
        declaration: &DefinitionId,
        arguments: Vec<TypeId>,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        let source =
            self.declaration_module(declaration)
                .ok_or(MirLoweringError::MissingBinding(
                    "local function source module",
                ))?;
        let Some(ResolvedName::Function(function)) = source
            .environment()
            .declarations()
            .definition_target(declaration)
        else {
            return Err(MirLoweringError::MissingBinding("local callable identity"));
        };
        self.enqueue_script(source, function, arguments, span)
    }
}
