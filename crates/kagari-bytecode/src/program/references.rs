//! Definition reference traversal for the owning records.
use crate::program::BytecodeProgram;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for BytecodeProgram {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for value0 in &self.modules {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        self.exports.visit_definition_ids(visit, cancel)?;
        self.update_evidence.visit_definition_ids(visit, cancel)
    }
}
