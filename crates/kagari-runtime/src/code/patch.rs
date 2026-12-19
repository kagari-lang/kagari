//! Private P3 preparation. H3 owns the atomic installation of this batch.
//! Its body numbers are local to this input, including exact targets.

use std::{collections::HashSet, mem, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{self, Authority, Directory, Extension, Patch, VerifiedPatch},
    program::contract::Row,
};
use kagari_exec::ids::FunctionRef;
use thiserror::Error;

use super::{
    AdmittedNatives, AggregateContracts, CodeLease, Descriptors, InterfaceLink, LinkError,
    NativeTargets, SlotPlan, StagedProgram, StaticSlots, compiled::ProjectionFacts, link_modules,
    preparation, units,
};
use crate::heap::strings::StringLiteralPool;

pub(crate) struct Binary<'a> {
    pub(crate) base: &'a StagedProgram,
    pub(crate) owners: &'a HashSet<ModuleIdentity>,
}

impl Authority for Binary<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        self.owners.contains(owner)
            && !self
                .base
                .reload
                .native_bindings
                .as_ref()
                .is_some_and(|native| native.library_modules.contains(owner))
    }

    fn relationship(&self, _: &Patch, _: Row) -> bool {
        // No independent realization accompanies a standalone input.
        false
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

#[derive(Debug, Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Patch(#[from] patch::Error),
    #[error(transparent)]
    Link(#[from] LinkError),
}

pub(crate) struct Linked {
    pub(crate) units: Box<[Arc<CodeLease>]>,
    pub(crate) extension: Extension,
}

impl Binary<'_> {
    pub(crate) fn prepare(
        &self,
        directory: &Directory,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Linked, Error> {
        let verified =
            directory.verify_bytes(bytes, self, self.base.image.natives.has_buffer(), cancel)?;
        Ok(self.base.link_change(verified, cancel)?)
    }
}

impl StagedProgram {
    fn link_change(
        &self,
        verified: VerifiedPatch,
        cancel: &CancellationToken,
    ) -> Result<Linked, LinkError> {
        let VerifiedPatch {
            mut parts,
            local_roots,
            slots: wire_to_stable,
            extension,
            ..
        } = verified;
        let epoch = self
            .image
            .epoch()
            .checked_add(1)
            .ok_or(LinkError::IdentityExhausted)?;
        let slots = SlotPlan {
            inherited: self.image.named_slot_count(),
            wire_to_stable,
            by_identity: Default::default(),
            stable_to_body: Vec::new(),
        };
        let (statics, _additions) = StaticSlots::patch(&parts.program, self, cancel)?;
        let mut interfaces = InterfaceLink::patch(
            &parts.program.modules,
            &parts.vtable_abis,
            self,
            &slots,
            cancel,
        )?;
        let aggregates = AggregateContracts::link(
            &parts.program,
            &parts.layout_definitions,
            &parts.enum_storage,
            cancel,
        )?;
        let mut literals = StringLiteralPool::default();
        let modules = link_modules(
            &parts.program,
            mem::take(&mut parts.layouts),
            &mut literals,
            &self.image.host,
            cancel,
        )?;
        let mut natives = AdmittedNatives::patch(
            &parts.program,
            self,
            &NativeTargets::new(
                &parts.program,
                &slots,
                &interfaces,
                &aggregates,
                &parts.packed_enums,
                cancel,
            )?,
            cancel,
        )?;
        natives.require_calls(&parts.program, &parts.owners, &parts.decoded, cancel)?;
        let _append = interfaces.resolve_patch(&parts.program.modules, &natives.imports, cancel)?;

        let mut named = HashSet::new();
        let prepared = preparation::Batch {
            slots: &slots,
            named: &mut named,
            statics: &statics,
            interfaces: &mut interfaces,
            modules,
            natives: &natives,
            projection: ProjectionFacts {
                projected: Vec::new(),
                local_roots,
            },
        }
        .prepare(&mut parts, epoch, true, cancel)?;
        let base = &self.image.code.descriptors;
        let descriptors = Arc::new(Descriptors {
            image_id: prepared.image_id,
            lineage_id: base.lineage_id,
            epoch,
            aggregates,
            packed_enums: parts.packed_enums,
            dto_schemas: Arc::clone(&base.dto_schemas),
            collections: Arc::clone(&base.collections),
        });
        let units = units::link(prepared.bodies, prepared.edges, descriptors, cancel)?;
        Ok(Linked { units, extension })
    }
}
