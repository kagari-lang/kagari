//! Identity traversal keeps exports in the enclosing Program's retained scope.

use crate::exports::{ProgramExports, TypeExport};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for TypeExport {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Declaration(id) => visit(id),
            Self::Closed(ty) => ty.visit_definition_ids(visit, cancel),
            Self::OpenAlias { .. } => Ok(()),
        }
    }
}

impl DefinitionReferences for ProgramExports {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.check_shape(cancel)?;
        for namespace in self.namespaces.values() {
            for id in namespace.functions.values().chain(namespace.data.values()) {
                check_cancel(cancel)?;
                visit(id)?;
            }
            for export in namespace.types.values() {
                export.visit_definition_ids(visit, cancel)?;
            }
        }
        if let Some(id) = &self.entry {
            visit(id)?;
        }
        Ok(())
    }
}
