//! Candidate-only assembly: retained bodies and bridge recipes are never regenerated.

use crate::source::lower::{
    FinishedModule, MirLoweringError, ModuleLowering, ModuleLoweringInputs, host,
    instances::MirLoweringOptions,
};
use kagari_mir::{function::MirModule, ids::InstanceId};

impl ModuleLowering<'_> {
    /// Move closed lowering products into the candidate, assigning final bridge IDs.
    pub fn finish(
        self,
        inputs: &ModuleLoweringInputs<'_>,
        available: &MirLoweringOptions,
    ) -> Result<FinishedModule, MirLoweringError> {
        self.check_budget(available)?;
        if !self.ready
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
        let mut functions = self.functions;
        for mut bridge in self.bridges.functions {
            available
                .cancel
                .check()
                .map_err(|_| MirLoweringError::Cancelled)?;

            bridge.id = InstanceId::new(functions.len());
            functions.push(bridge);
        }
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
            module_slots: self.instances.static_slots,
            abi: self.abi,
            functions,
        };
        mir.external_types =
            host::collect(inputs, &self.instances.host_types, &mir, &available.cancel)?;
        Ok(FinishedModule {
            module: mir,
            boxing_proofs: self.instances.boxing_proofs,
            classifications: self.classifications,
            source_bodies: self.source_bodies,
        })
    }
}
