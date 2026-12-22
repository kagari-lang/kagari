//! Prepare one immutable successor to an exact installation snapshot.
//! Its body numbers are local to this input, including exact targets.

use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::Arc,
};

use crate::compact::patch::Error;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Authority, Directory, Function, Patch, VerifiedPatch},
    program::contract::Row,
};
use kagari_exec::ids::FunctionRef;

use super::{
    ActiveSlot, AdmittedNatives, BodyIndex, Catalog, ClosureTags, CodeLease, Descriptors, Dispatch,
    InterfaceLink, Labels, LineageReloadState, LinkError, NativeTargets, ProgramImage,
    StagedProgram, StaticSlots, Storage,
    compiled::{CodePreparation, NativeLink},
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
        poll(cancel)?;
        let (directory, code) = self.base.change_inputs()?;
        let verified =
            directory.verify_bytes(bytes, self, self.base.image.natives.has_buffer(), cancel)?;
        self.base.link_change(verified, directory, code, cancel)
    }
}

impl StagedProgram {
    pub(crate) fn directory(&self) -> Result<&Directory, LinkError> {
        self.change_inputs().map(|(directory, _)| directory)
    }

    fn change_inputs(&self) -> Result<(&Directory, CodePreparation<'_>), LinkError> {
        let code = self.update_code()?;
        match &self.reload.catalog {
            Catalog::Installed(directory) => Ok((directory, code)),
            Catalog::Fixed { .. } => Err(LinkError::MissingReloadContract),
        }
    }

    pub(crate) fn prepare_change(
        &self,
        patch: Patch,
        approval: &impl Authority,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        poll(cancel)?;
        let (directory, code) = self.change_inputs()?;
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
            directory.verify(patch, approval, self.image.natives.has_buffer(), cancel)?;
        self.link_change(verified, directory, code, cancel)
    }

    fn link_change(
        &self,
        verified: VerifiedPatch,
        directory: &Directory,
        code: CodePreparation<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let VerifiedPatch {
            bodies,
            slots,
            extension,
            ..
        } = verified;
        let epoch = self
            .image
            .epoch()
            .checked_add(1)
            .ok_or(LinkError::IdentityExhausted)?;
        let dispatch = self.image.code.dispatch();
        let jit = &self.reload.jit;
        let mut named = HashSet::new();
        let mut addresses = dispatch.addresses.clone();
        let mut retired = Vec::new();
        let mut entry = None;
        for (i, slot) in slots
            .iter()
            .take(bodies.program().functions.len())
            .enumerate()
        {
            poll(cancel)?;
            let Some(slot) = *slot else { continue };
            let wire = FunctionRef::new(i);
            if self.image.entry == Some(slot) {
                entry = Some(wire)
            }
            if let Some(old) = dispatch.active_funcs.get(slot.index()) {
                if old.named_callable {
                    named.insert(wire);
                }
                if let Some(index) = &mut addresses {
                    index.remove(&old.unit, &mut retired, cancel)?;
                }
            }
        }
        // Only an installed fixed pair can justify removing the protocol
        // calls. Local references may follow every supplied body.
        let mut iterations = HashMap::new();
        if !self.reload.iterations.is_empty() {
            let mut local = HashMap::new();
            for (i, slot) in slots.iter().enumerate() {
                poll(cancel)?;
                if let Some(slot) = slot {
                    local.insert(*slot, FunctionRef::new(i));
                }
            }
            for (slot, &wire) in &local {
                poll(cancel)?;
                if let Some(pull) = self.reload.iterations.get(slot)
                    && let Some(&target) = local.get(pull)
                {
                    iterations.insert(wire, target);
                }
            }
        }
        let (mut parts, projection) = bodies
            .prepare_for_link(&iterations, jit.projection(entry), &named, cancel)
            .map_err(LinkError::from)?;
        let mut labels = Labels::collect(&mut parts.program, cancel)?;
        let mut directory = directory.clone();
        directory.commit(extension, cancel)?;
        let (static_slots, additions) = StaticSlots::link(&parts.program, Some(self), cancel)?;
        let mut interfaces = InterfaceLink::patch(
            &parts.program.modules,
            &parts.vtable_abis,
            self,
            &slots,
            cancel,
        )?;
        let base = &self.image.code.descriptors;
        // Resolve storage sites against stable installed indices, including
        // sites in new bodies that refer to an existing product.
        parts.storage_layouts = base
            .storage_layouts
            .extended(parts.storage_layouts, cancel)
            .map_err(|_| LinkError::Cancelled)?;
        let aggregates = base.aggregates.extended(
            &parts.program,
            &parts.layout_definitions,
            &parts.enum_storage,
            cancel,
        )?;
        let literals = self.image.literals.clone();
        let modules = link_modules(
            &parts.program,
            mem::take(&mut parts.layouts),
            &literals,
            false,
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
                &parts.storage_layouts,
                cancel,
            )?,
            cancel,
        )?;
        let tables = interfaces.resolve(&parts.program.modules, &natives.imports, cancel)?;

        let mut prepared = preparation::Batch {
            slots: &slots,
            named: &mut named,
            statics: &static_slots,
            interfaces: &mut interfaces,
            modules,
            natives: &mut natives,
            projection,
        }
        .prepare(&mut parts, epoch, cancel)?;
        let closure_tags = ClosureTags::link(
            Some(self),
            &prepared.projected,
            &mut prepared.bodies,
            cancel,
        )?;
        let mut transport = HashSet::new();
        for (i, target) in prepared.bodies.iter().enumerate() {
            poll(cancel)?;
            if let Some(slot) = slots[i]
                && dispatch
                    .active_funcs
                    .get(slot.index())
                    .is_none_or(|active| {
                        active.uniform_transport
                            && self.image.function(slot).unwrap().transport() == target.transport()
                    })
            {
                transport.insert(slot);
            }
        }
        if let Some(index) = &mut addresses {
            index.assign(&mut prepared.bodies, &mut prepared.projected, cancel)?;
        }
        code.specialize(
            &mut prepared.projected,
            &prepared.bodies,
            &slots,
            |slot| transport.contains(&slot),
            &natives.dispatch,
            cancel,
        )?;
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
            storage_layouts: parts.storage_layouts,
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
        natives.dispatch.bind_helpers(
            Some(&self.image.natives),
            &units,
            addresses.as_mut(),
            cancel,
        )?;
        if let Some(index) = &mut addresses {
            index.insert(&units, &slots, &additions, &mut prepared.projected, cancel)?;
        }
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
            let next = ActiveSlot {
                labels: labels.get_mut(ordinal).and_then(Option::take),
                body,
                unit: Arc::clone(unit),
                introduced_in: active
                    .as_ref()
                    .map_or(descriptors.image_id, |old| old.introduced_in),
                named_callable: active.as_ref().is_some_and(|old| old.named_callable),
                uniform_transport: transport.contains(&slot),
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
        let (compiled, _) = code.prepare(
            prepared.projected,
            NativeLink {
                id: descriptors.image_id,
                units: &units,
                addresses: addresses.as_ref(),
                entry,
                slots: active_funcs.len(),
                retired,
                base: dispatch.compiled.backend(),
            },
            cancel,
        )?;
        let code = Arc::new(CodeLease {
            descriptors,
            storage: Storage::Root(Box::new(Dispatch {
                addresses,
                active_funcs,
                compiled,
                closure_tags,
            })),
        });
        Ok(Self {
            base_image_id: Some(self.image.image_id()),
            image: Arc::new(ProgramImage {
                overflow: self.image.overflow,
                code,
                literals,
                interfaces: tables,
                statics,
                host: self.image.host.clone(),
                natives: natives.dispatch,
                entry: self.image.entry,
            }),
            reload: Arc::new(LineageReloadState {
                root: self.reload.root.clone(),
                catalog: Catalog::Installed(Box::new(directory)),
                iterations: self.reload.iterations.clone(),
                static_slots,
                interface_slots: interfaces.finish(),
                native_slots: natives.slots,
                native_bindings: self.reload.native_bindings.clone(),
                jit: self.reload.jit.clone(),
            }),
        })
    }
}
