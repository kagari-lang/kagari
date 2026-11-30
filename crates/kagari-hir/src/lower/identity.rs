//! Scoped definition references retained by lowered records.

use crate::{hir::item::function::FunctionImplementation, lower::LoweredModule};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        mapping::{DefinitionMappingError, check_cancel},
        scoped::DefinitionReferences,
        table::DefinitionId,
    },
};

impl DefinitionReferences for LoweredModule {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionMappingError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionMappingError> {
        check_cancel(cancel)?;
        for function in &self.module.functions {
            check_cancel(cancel)?;
            if let FunctionImplementation::Native(contract) = &function.implementation {
                contract.visit_definition_ids(visit, cancel)?;
            }
        }
        for item in &self.module.traits {
            check_cancel(cancel)?;
            if let Some(relationship) = &item.conversion_adapter {
                relationship.visit_definition_ids(visit, cancel)?;
            }
        }
        Ok(())
    }
}
