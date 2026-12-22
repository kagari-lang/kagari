//! Collect concrete interface demands from MIR and Native result adapters.

use indexmap::IndexSet;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    call_contracts::construction::evidence::{ConstructionSelection, ConstructionWitness},
    exec_types::{InterfaceTable, InterfaceTableApplication},
    native_import::{NativeImport, callables::NativeCallableApplication},
};
use kagari_types::ty::{
    Ty, matching::matches_except_projections, substitution::TypeTransformError,
};

#[cfg(test)]
mod tests;

/// Exact executable bodies are already closed. Only explicit table applications
/// and selected construction witnesses can add demands, in first-use order.
#[derive(Default)]
pub struct ConstructionDemands {
    instances: IndexSet<InterfaceTableApplication>,
}

impl ConstructionDemands {
    /// Iterate unique demands in discovery order.
    pub fn instances(&self) -> impl Iterator<Item = &InterfaceTableApplication> {
        self.instances.iter()
    }

    /// Record a closed result adapter. Native member operations add no table.
    pub fn native(&mut self, import: &NativeImport) -> Result<(), TypeTransformError> {
        if (import.result_adapter.is_some() || !import.callables.is_empty())
            && !import.instance.arguments.iter().all(Ty::is_concrete)
        {
            return Err(TypeTransformError::InvalidContract);
        }
        if let Some(adapter) = &import.result_adapter {
            self.remember(&adapter.implementation)?;
        }
        Ok(())
    }

    pub(crate) fn declared(
        &mut self,
        instance: &InterfaceTableApplication,
        operations: &[NativeCallableApplication],
        constructions: &[ConstructionWitness],
        cancel: &CancellationToken,
    ) -> Result<(), TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        visit_constructions(operations, constructions, 0, cancel, &mut |nested| {
            self.remember(nested)
        })?;
        self.remember(instance)
    }

    fn remember(&mut self, instance: &InterfaceTableApplication) -> Result<(), TypeTransformError> {
        if !instance.key.valid()
            || instance.arguments.len() > 4096
            || !instance
                .arguments
                .iter()
                .all(|ty| ty.is_concrete() && ty.within_wire_limits())
        {
            return Err(TypeTransformError::InvalidContract);
        }
        self.instances.insert(instance.clone());
        Ok(())
    }
}

fn visit_constructions(
    operations: &[NativeCallableApplication],
    constructions: &[ConstructionWitness],
    depth: usize,
    cancel: &CancellationToken,
    remember: &mut impl FnMut(&InterfaceTableApplication) -> Result<(), TypeTransformError>,
) -> Result<(), TypeTransformError> {
    if depth > 64 && (!constructions.is_empty() || !operations.is_empty()) {
        return Err(TypeTransformError::LimitExceeded);
    }
    // Only construction witnesses can introduce a table. Member operations
    // are leaves and need no scan here, but participate in the depth check.
    for construction in constructions.iter().rev() {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if let ConstructionSelection::Declared {
            implementation,
            operations,
            constructions,
        } = &construction.selection
        {
            remember(implementation)?;
            visit_constructions(operations, constructions, depth + 1, cancel, remember)?;
        }
    }
    Ok(())
}

/// Match the actual receiver and destination of a declared boxing instruction.
/// The caller has already resolved the table key within the module's dependencies.
pub(super) fn matches_operands(
    table: &InterfaceTable,
    arguments: &[Ty],
    receiver: &Ty,
    view: &Ty,
    cancel: &CancellationToken,
) -> bool {
    let Some(table) = table.instantiate(arguments, &[]) else {
        return false;
    };
    receiver.is_concrete()
        && view.is_concrete()
        && matches_except_projections(&table.trait_type, view, cancel).unwrap_or(false)
        && matches_except_projections(&table.for_type, receiver, cancel).unwrap_or(false)
}
