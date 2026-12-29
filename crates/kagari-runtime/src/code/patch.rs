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
    AdmittedNatives, BodyId, BodyIndex, BodyRef, Catalog, ClosureTags, Descriptors, Draft,
    InterfaceLink, Labels, LineageReloadState, LinkError, NativeTargets, ProgramImage, Published,
    Revision, StaticSlots,
    compiled::{CodePreparation, NativeLink},
    control,
    interfaces::ViewId,
    link_modules, poll, preparation, statics, units,
};

/// Mutable facts have stable identities across wire and address reuse.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Dependency {
    Binding(FunctionRef),
    Definition(BodyId),
    Receivers(ViewId),
}

#[derive(Debug, Default)]
pub(crate) struct ChangedFacts {
    pub(crate) retired: Vec<(BodyId, u32)>,
    pub(crate) facts: HashSet<Dependency>,
}

impl ChangedFacts {
    pub(crate) fn retire(&mut self, id: BodyId, address: u32) {
        self.retired.push((id, address));
        self.facts.insert(Dependency::Definition(id));
    }
}

pub(crate) struct Binary<'a> {
    pub(crate) base: &'a Published,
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
    pub(crate) fn prepare(&self, bytes: &[u8], cancel: &CancellationToken) -> Result<Draft, Error> {
        poll(cancel)?;
        let (directory, code) = self.base.change_inputs()?;
        let verified = directory.verify_bytes(
            bytes,
            self,
            self.base.revision.code.natives.has_buffer(),
            cancel,
        )?;
        self.base.link_change(verified, directory, code, cancel)
    }
}

impl Published {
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
    ) -> Result<Draft, Error> {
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
        let verified = directory.verify(
            patch,
            approval,
            self.revision.code.natives.has_buffer(),
            cancel,
        )?;
        self.link_change(verified, directory, code, cancel)
    }

    fn link_change(
        &self,
        verified: VerifiedPatch,
        directory: &Directory,
        code: CodePreparation<'_>,
        cancel: &CancellationToken,
    ) -> Result<Draft, Error> {
        let VerifiedPatch {
            bodies,
            slots,
            extension,
            ..
        } = verified;
        let epoch = self
            .revision
            .epoch()
            .checked_add(1)
            .ok_or(LinkError::IdentityExhausted)?;
        let dispatch = &self.revision.code;
        let jit = &self.reload.jit;
        let mut named = HashSet::new();
        let mut addresses = dispatch.addresses.clone();
        let mut changes = self.revision.compiled.is_jit().then(ChangedFacts::default);
        let mut entry = None;
        for (i, slot) in slots
            .iter()
            .take(bodies.program().functions.len())
            .enumerate()
        {
            poll(cancel)?;
            let Some(slot) = *slot else { continue };
            if let Some(changes) = &mut changes {
                changes.facts.insert(Dependency::Binding(slot));
            }
            let wire = FunctionRef::new(i);
            if self.revision.code.entry == Some(slot) {
                entry = Some(wire)
            }
            if let Some(old) = dispatch.active_funcs.get(slot.index()) {
                if old.named_callable {
                    named.insert(wire);
                }
                if let Some(index) = &mut addresses {
                    index.remove(&old.target.unit, changes.as_mut(), cancel)?;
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
        let base = &self.revision.code.descriptors;
        let aggregates = base.aggregates.extended(
            &parts.program,
            &parts.layout_definitions,
            &parts.enum_storage,
            cancel,
        )?;
        let literals = self.revision.code.literals.clone();
        let modules = link_modules(
            &parts.program,
            mem::take(&mut parts.layouts),
            &literals,
            false,
            &self.revision.code.host,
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
        let tables = interfaces.resolve(&natives.imports, cancel)?;
        if let Some(changes) = &mut changes {
            tables.changed_receivers(&dispatch.interfaces, changes, cancel)?;
        }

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
        if let Some(index) = &mut addresses {
            index.assign(&mut prepared.bodies, &mut prepared.projected, cancel)?;
        }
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
            descriptors.image_id,
            cancel,
        )?;
        #[cfg(test)]
        natives.dispatch.bind_helpers(
            Some(&self.revision.code.natives),
            &units,
            addresses.as_mut(),
            cancel,
        )?;
        if let Some(index) = &mut addresses {
            index.insert(&units, &slots, &additions, &mut prepared.projected, cancel)?;
        }
        let statics = statics::install(Some(self), additions, &units, &descriptors, cancel)?;
        let mut active_funcs = self.revision.code.active_funcs.clone();
        for (ordinal, unit) in units.iter().enumerate() {
            poll(cancel)?;
            let Some(slot) = slots[ordinal] else {
                continue;
            };
            let body = BodyIndex::new(ordinal as u32);
            active_funcs.install(
                slot,
                BodyRef {
                    unit: unit.clone(),
                    local: body,
                },
                labels.get_mut(ordinal).and_then(Option::take),
            )?;
        }
        for wire in named {
            poll(cancel)?;
            active_funcs.mark_named(slots[wire.index()].expect("named callable"));
        }
        natives.dispatch.specialize(
            &mut prepared.projected,
            &units,
            &slots,
            |slot| {
                active_funcs
                    .get(slot.index())
                    .expect("resolved slot")
                    .uniform_transport
            },
            &descriptors.storage_layouts,
            cancel,
        )?;
        let image = ProgramImage {
            descriptors,
            addresses,
            active_funcs,
            closure_tags,
            overflow: self.revision.code.overflow,
            literals,
            interfaces: tables,
            statics,
            host: self.revision.code.host.clone(),
            natives: natives.dispatch,
            entry: self.revision.code.entry,
        };
        let (compiled, changes) = code.prepare(
            prepared.projected,
            NativeLink {
                id: image.image_id(),
                units: &units,
                slots: &slots,
                entry,
                image: &image,
                changes,
                base: self.revision.compiled.backend(),
            },
            cancel,
        )?;
        Ok(Draft {
            base_image_id: self.revision.image_id(),
            changes,
            next: Published {
                revision: Revision {
                    compiled,
                    code: image,
                }
                .shared(),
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
            },
        })
    }
}
