//! Reference traversal of native module declarations.
use crate::callable::{CallableImplementation, Signature};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for CallableImplementation {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Required => {}
            Self::Script => {}
            Self::Native(field0) => {
                check_cancel(cancel)?;
                visit(field0)?;
            }
        }
        Ok(())
    }
}

impl DefinitionReferences for Signature {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for value0 in &self.params {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.result.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}
