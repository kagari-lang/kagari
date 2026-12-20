//! Candidate-only assembly: retained bodies and bridge recipes are never regenerated.

use crate::source::lower::{
    FinishedModule, MirLoweringError, ModuleLowering, ModuleLoweringInputs, host,
    instances::{MirLoweringOptions, limit_diagnostic},
};
use kagari_exec::updates::UpdateError;
use kagari_mir::{function::MirModule, ids::InstanceId};

impl ModuleLowering<'_> {
    /// Move closed lowering products into the candidate, assigning final bridge IDs.
    pub fn finish(
        mut self,
        inputs: &ModuleLoweringInputs<'_>,
        options: &MirLoweringOptions,
    ) -> Result<FinishedModule, MirLoweringError> {
        options
            .cancel
            .check()
            .map_err(|_| MirLoweringError::Cancelled)?;
        if self.failed_in.is_some()
            || !self.ready
            || self.functions.len() != self.instances.instances.len()
            || self.bridges.processed != self.instances.interface_bridges.len()
            || !self.instances.layout_roots.is_empty()
        {
            return Err(MirLoweringError::MissingBinding(
                "unfinished module lowering",
            ));
        }
        let module = self.owner;
        Self::check_owner(module, inputs)?;
        if let Some(changes) = &inputs.changes {
            changes.complete_abi(&mut self, inputs, &options.cancel)?;
        }
        let base = self.functions.len();
        let count = base.checked_add(self.bridges.functions.len());
        if count.is_none_or(|count| count > u32::MAX as usize) {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "function instances",
                u32::MAX as usize,
                Default::default(),
            )));
        }
        let mut functions = self.bridges.functions;
        for (offset, bridge) in functions.iter_mut().enumerate() {
            options
                .cancel
                .check()
                .map_err(|_| MirLoweringError::Cancelled)?;

            bridge.id = InstanceId::new(base + offset);
        }
        self.functions
            .try_reserve(functions.len())
            .map_err(|_| MirLoweringError::Update(UpdateError::LimitExceeded))?;
        self.functions.append(&mut functions);
        let mut mir = MirModule {
            native_targets: self.instances.native_targets,
            interface_instances: self.instances.interface_instances,
            external_types: Vec::new(),
            dependencies: inputs
                .compilation
                .dependencies(module.source().module_identity())
                .expect("checked dependencies")
                .to_vec(),
            structures: self.layouts.structures,
            enumerations: self.layouts.enumerations,
            identity: module.source().module_identity().clone(),
            source_name: module.source().name().to_owned(),
            module_slots: self.instances.static_slots.into_values().collect(),
            abi: self.abi,
            functions: self.functions,
        };
        mir.external_types =
            host::collect(inputs, &self.instances.host_types, &mir, &options.cancel)?;
        Ok(FinishedModule {
            module: mir,
            boxing_proofs: self.instances.boxing_proofs,
            classifications: self.classifications,
            source_bodies: self.source_bodies,
        })
    }
}
