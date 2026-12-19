//! Prepare one immutable successor to an exact installation snapshot.
//! Its body numbers are local to this input, including exact targets.

use std::{collections::HashSet, mem, sync::Arc};

use crate::compact::{jit::JitPreparationConfig, patch::Error};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
#[cfg(feature = "patch-tests")]
use kagari_bytecode::patch::Function;
use kagari_bytecode::{
    patch::{Authority, Directory, Patch, VerifiedPatch},
    program::contract::Row,
    verify::VerifiedCompactProgram,
};
use kagari_exec::ids::FunctionRef;

use super::{
    ActiveSlot, AdmittedNatives, Bindings, BodyIndex, BodyTable, CodeLease, CompiledCode,
    Descriptors, Dispatch, History, InterfaceLink, LineageReloadState, LinkError, NativeTargets,
    ProgramImage, Retained, StagedProgram, StaticSlots, Storage, compiled::ProjectionFacts,
    control, link_modules, poll, preparation, statics, units,
};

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

impl Binary<'_> {
    pub(crate) fn prepare(
        &self,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<StagedProgram, Error> {
        let directory = self.base.directory()?;
        let verified =
            directory.verify_bytes(bytes, self, self.base.image.natives.has_buffer(), cancel)?;
        self.base.link_change(verified, cancel)
    }
}

impl StagedProgram {
    /// The private VM pilot accepts the same initial product as the oracle.
    pub(crate) fn incremental(
        product: VerifiedCompactProgram,
        bindings: Bindings,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let directory =
            Directory::new(&product, cancel)?.ok_or(LinkError::MissingReloadContract)?;
        let mut staged =
            Self::link_initial(product, bindings, &JitPreparationConfig::default(), cancel)?;
        Arc::get_mut(&mut staged.reload)
            .expect("private cold state")
            .history = History::Incremental(Box::new(directory));
        Ok(staged)
    }

    pub(crate) fn directory(&self) -> Result<&Directory, LinkError> {
        match &self.reload.history {
            History::Incremental(directory) => Ok(directory),
            History::Complete(_) => Err(LinkError::MissingReloadContract),
        }
    }

    #[cfg(feature = "patch-tests")]
    pub(crate) fn prepare_change(
        &self,
        patch: Patch,
        approval: &impl Authority,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        // A checked realization can add a fixed application, but can never
        // replace code already selected by the provider installation.
        if let Some(bindings) = &self.reload.native_bindings {
            for entry in &patch.functions {
                poll(cancel)?;
                if let Function::Replace(body) = entry
                    && bindings.library_modules.contains(body.identity.module())
                {
                    return Err(
                        LinkError::FixedImplementation(body.identity.declaration.clone()).into(),
                    );
                }
            }
        }
        let verified =
            self.directory()?
                .verify(patch, approval, self.image.natives.has_buffer(), cancel)?;
        self.link_change(verified, cancel)
    }

    fn link_change(
        &self,
        verified: VerifiedPatch,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let VerifiedPatch {
            mut parts,
            local_roots,
            slots,
            extension,
            ..
        } = verified;
        let epoch = self
            .image
            .epoch()
            .checked_add(1)
            .ok_or(LinkError::IdentityExhausted)?;
        let facts = self
            .reload
            .facts
            .patch(&parts.program, self, &slots, cancel)?;
        let mut directory = self.directory()?.clone();
        directory.commit(extension, cancel)?;
        let (static_slots, additions) = StaticSlots::patch(&parts.program, self, cancel)?;
        let mut interfaces = InterfaceLink::patch(
            &parts.program.modules,
            &parts.vtable_abis,
            self,
            &slots,
            cancel,
        )?;
        let base = &self.image.code.descriptors;
        let aggregates = base.aggregates.extended(
            &parts.program,
            &parts.layout_definitions,
            &parts.enum_storage,
            cancel,
        )?;
        let mut literals = self.image.literals.clone();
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
        let tables = interfaces.resolve(&parts.program.modules, &natives.imports, None, cancel)?;

        let mut named = HashSet::new();
        let mut prepared = preparation::Batch {
            slots: &slots,
            named: &mut named,
            statics: &static_slots,
            interfaces: &mut interfaces,
            modules,
            natives: &natives,
            projection: ProjectionFacts {
                projected: Vec::new(),
                local_roots,
            },
        }
        .prepare(&mut parts, epoch, true, cancel)?;
        control::select_calls(
            &mut prepared.bodies,
            &parts.known_receivers,
            &tables,
            cancel,
        )?;
        let descriptors = Arc::new(Descriptors {
            image_id: prepared.image_id,
            lineage_id: base.lineage_id,
            epoch,
            aggregates,
            packed_enums: base
                .packed_enums
                .extended(parts.packed_enums, cancel)
                .map_err(|_| LinkError::Cancelled)?,
            dto_schemas: Arc::clone(&base.dto_schemas),
            collections: Arc::clone(&base.collections),
        });
        let units = units::link(
            prepared.bodies,
            prepared.edges,
            Arc::clone(&descriptors),
            cancel,
        )?;
        #[cfg(test)]
        natives
            .dispatch
            .bind_helpers(Some(&self.image.natives), &units, cancel)?;
        let statics = statics::install(
            Some(self),
            additions,
            |index| &units[index.index() as usize],
            cancel,
        )?;
        let mut active_funcs = self.image.code.dispatch().active_funcs.clone();
        for (ordinal, unit) in units.iter().enumerate() {
            poll(cancel)?;
            let Some(slot) = slots[ordinal] else {
                continue;
            };
            let body = BodyIndex::new(ordinal as u32);
            let active = active_funcs.get_mut(slot.index());
            let target = unit.body(body).expect("prepared replacement");
            let next = ActiveSlot {
                body,
                unit: Some(Arc::clone(unit)),
                introduced_in: active
                    .as_ref()
                    .map_or(descriptors.image_id, |old| old.introduced_in),
                named_callable: active.as_ref().is_some_and(|old| old.named_callable),
                uniform_transport: active.as_ref().is_none_or(|old| {
                    old.uniform_transport
                        && self
                            .image
                            .function(slot)
                            .expect("installed function")
                            .transport()
                            == target.transport()
                }),
            };
            if let Some(active) = active {
                *active = next;
            } else {
                debug_assert_eq!(slot.index(), active_funcs.len());
                active_funcs.push(next)?;
            }
        }
        for wire in named {
            poll(cancel)?;
            let slot = slots[wire.index()].expect("named callable");
            if !active_funcs
                .get(slot.index())
                .expect("resolved slot")
                .named_callable
            {
                active_funcs
                    .get_mut(slot.index())
                    .expect("resolved slot")
                    .named_callable = true;
            }
        }
        let code = Arc::new(CodeLease {
            descriptors,
            storage: Storage::Root(Box::new(Dispatch {
                bodies: BodyTable::Vm,
                active_funcs,
                compiled: CompiledCode::Bytecode,
                closure_tags: None,
                templates: Vec::new(),
            })),
        });
        Ok(Self {
            base_image_id: Some(self.image.image_id()),
            image: Arc::new(ProgramImage {
                overflow: self.image.overflow,
                code,
                retained: Retained::default(),
                literals,
                interfaces: tables,
                statics,
                host: self.image.host.clone(),
                natives: natives.dispatch,
                entry: self.image.entry,
            }),
            reload: Arc::new(LineageReloadState {
                root: self.reload.root.clone(),
                facts,
                history: History::Incremental(Box::new(directory)),
                static_slots,
                interface_slots: interfaces.finish(),
                native_slots: natives.slots,
                native_bindings: self.reload.native_bindings.clone(),
                jit: self.reload.jit.clone(),
            }),
        })
    }
}
