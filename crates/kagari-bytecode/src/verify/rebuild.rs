//! Reassemble an unchanged demand closure. Reassign module-local pool slots
//! in cold emission order. A change in instruction width needs normal assembly.

use super::{Budget, Diagnostics, Product, VerifiedCompactProgram, verify_function};
use crate::{
    catalog,
    patch::{Function, Patch},
    program::{
        CompactFunction, CompactProgram, ConstantPool, Origin, TypedConstant,
        contract::{BodyRole, ExportTarget},
    },
    word::{Opcode, Operands, decode_at, encode},
};
use kagari_base::{cancellation::CancellationToken, observe};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    num::NonZeroUsize,
};

/// Updated document identity and paired block ends in physical byte coordinates.
pub struct Document {
    pub length: u32,
    pub fingerprint: [u8; 32],
    /// Pairs of old and current body ends in physical document coordinates.
    pub ends: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Pool {
    constants: ConstantPool,
    // Export rows follow all interned instruction operands.
    suffix: usize,
}

impl Pool {
    fn remap(
        &mut self,
        function: &mut CompactFunction,
        input: &[TypedConstant],
        replacement: bool,
        cancel: &CancellationToken,
    ) -> Option<()> {
        let mut pc = 0;
        while pc < function.words.len() {
            cancel.check().ok()?;
            let ins = decode_at(&function.words, pc).ok()?;
            // Patch operands use local directories. Only literal loads are
            // relocated here. Never interpret other supplier or script slots
            // as indices into the base, even if the signatures would match.
            if replacement
                && (ins.operands.script_target().is_some()
                    || ins.opcode.is_static_access()
                    || matches!(
                        ins.operands,
                        Operands::CallNative { .. }
                            | Operands::MakeInterface { .. }
                            | Operands::Field { .. }
                            | Operands::Construct { .. }
                            | Operands::StructFieldWrite { .. }
                            | Operands::AggregateRead { .. }
                    ))
            {
                return None;
            }
            let start = pc;
            pc = ins.next_pc;
            let op = match ins.opcode {
                Opcode::LoadConst | Opcode::LoadConstWide => Opcode::LoadConst,
                Opcode::LoadString | Opcode::LoadStringWide => Opcode::LoadString,
                _ => continue,
            };
            let Operands::Index { reg, index } = ins.operands else {
                return None;
            };
            let next = self
                .constants
                .insert(input.get(index as usize)?.clone())
                .ok()?;
            if index != next {
                let encoded = encode(op, Operands::Index { reg, index: next }).ok()?;
                if encoded.as_words().len() != pc - start {
                    return None;
                }
                function.words[start..pc].copy_from_slice(encoded.as_words());
            }
        }
        Some(())
    }
}

impl VerifiedCompactProgram {
    /// Consume an admitted image and replace independent bodies. Only literal
    /// pools and document references are imported from the patch. This does
    /// not apply a live update. A miss leaves the caller free to compile
    /// normally. The caller must check cancellation before retrying.
    pub fn rebuild(
        mut self,
        patch: Patch,
        edits: &BTreeMap<String, Document>,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        // F6: an origin-only view cannot relocate or reproduce the original watches.
        if !self.diagnostics_preserved() {
            return None;
        }
        // The host attested only the original, unedited compiler product.
        self.editable_homes = HashMap::new();
        let Some(dirty) = assemble(&mut self.program, patch, edits, cancel)? else {
            return Self::with_jobs(self.program, jobs, cancel)
                .ok()
                .filter(Self::diagnostics_preserved);
        };
        // Layout applications depend on reference banks and return types.
        // Signatures, roles, incoming captures, and module visibility are fixed.
        // Only pool users and relocated diagnostic ranges can observe the edit.
        let _stage = observe::span("compact.recheck");
        observe::count("compact.rechecked_slots", dirty.len());
        let catalog = catalog::verify_product(&self.program, None, cancel).ok()?;
        let product = Product::new(catalog.graph, &self.closures, &catalog.vtables);
        let sections = self.program.check_sections(product.graph(), cancel).ok()?;
        if self.program.reload.is_some() != sections.reload
            || self.program.reflection.is_some() != sections.reflection
        {
            return None;
        }
        let mut diagnostics = Diagnostics::from_program(&self.program, cancel).ok()?;
        self.known_receivers
            .retain(|call| dirty.binary_search(&call.function.index()).is_err());
        self.length_bindings
            .retain(|&(id, _)| dirty.binary_search(&(id as usize)).is_err());
        for index in dirty {
            cancel.check().ok()?;
            let mut budget = Budget::for_body(&self.program.functions[index], cancel);
            let mut facts =
                verify_function(&product, index, None, &mut diagnostics, &mut budget).ok()?;
            if diagnostics != Diagnostics::Complete {
                return None;
            }
            // Only ordinary bodies can change on this path. Resume bodies may
            // have relocated diagnostics, but keep their exact reference bank.
            if !facts.park_liveness.is_empty() {
                let mask = &self.park_liveness[index].first()?.host_free;
                for park in &mut facts.park_liveness {
                    cancel.check().ok()?;
                    park.host_free.clone_from(mask);
                }
            }
            self.decoded[index] = facts.decoded;
            self.starts[index] = facts.starts;
            self.relocates[index] = facts.relocates;
            self.flow[index] = facts.flow;
            self.park_liveness[index] = facts.park_liveness;
            self.self_tail_calls[index] = facts.self_tail_calls;
            self.known_receivers.extend(facts.calls);
            self.length_bindings.extend(
                facts
                    .length_bindings
                    .into_iter()
                    .map(|pc| (index as u32, pc)),
            );
        }
        self.known_receivers
            .sort_unstable_by_key(|c| (c.function.index(), c.call));
        self.length_bindings.sort_unstable();
        cancel.check().ok()?;
        Some(self)
    }
}

fn assemble(
    image: &mut CompactProgram,
    patch: Patch,
    edits: &BTreeMap<String, Document>,
    cancel: &CancellationToken,
) -> Option<Option<Vec<usize>>> {
    let mut dirty = Vec::new();
    let mut local = true;
    let documents = &mut image.source_manifest.as_mut()?.documents;
    let mut shifts = HashMap::new();
    let mut files = HashMap::new();
    for (index, doc) in documents.iter_mut().enumerate() {
        cancel.check().ok()?;
        if let Some(edit) = edits.get(&doc.uri) {
            if files.insert(doc.uri.clone(), index as u32).is_some() {
                return None;
            }
            let resized = doc.byte_length != edit.length;
            doc.byte_length = edit.length;
            doc.fingerprint = edit.fingerprint;
            if resized || edit.ends.iter().any(|(old, new)| old != new) {
                shifts.insert(index as u32, &edit.ends);
            }
        }
    }
    if files.len() != edits.len() {
        return None;
    }
    let mut replacements = HashMap::new();
    let mut changed_owners = HashSet::new();
    for item in patch.functions {
        cancel.check().ok()?;
        let Function::Replace(mut body) = item else {
            return None;
        };
        if !body.identity.arguments.is_empty() || body.identity.generated.is_some() {
            return None;
        }
        for pc in &mut body.debug.origins {
            cancel.check().ok()?;
            if let Origin::Source { file, .. } = &mut pc.origin {
                let doc = patch
                    .source_manifest
                    .as_ref()?
                    .documents
                    .get(*file as usize)?;
                *file = *files.get(&doc.uri)?;
                if &documents[*file as usize] != doc {
                    return None;
                }
            }
        }
        changed_owners.insert(body.identity.declaration.module().clone());
        if replacements.insert(body.identity.clone(), body).is_some() {
            return None;
        }
    }
    let mut owners = HashMap::new();
    let mut pools = HashMap::new();
    let parts: HashMap<_, _> = patch
        .modules
        .iter()
        .filter(|p| changed_owners.contains(&p.module.identity))
        .map(|p| (&p.module.identity, &p.module.constants))
        .collect();
    for (index, module) in image.modules.iter().enumerate() {
        if let Some(new) = parts.get(&module.identity) {
            owners.insert(&module.identity, (index, new));
            pools.insert(
                index,
                Pool {
                    suffix: module.constants.len(),
                    ..Default::default()
                },
            );
        }
    }
    for module in &image.modules {
        cancel.check().ok()?;
        for export in &module.exports {
            if let ExportTarget::Constant(row) = export.target
                && let Some(pool) = pools.get_mut(&row.owner.index())
            {
                pool.suffix = pool.suffix.min(row.index as usize);
            }
        }
    }
    for (slot, body) in image.functions.iter_mut().enumerate() {
        let mut affected = false;
        cancel.check().ok()?;
        let replacement = replacements.remove(&body.identity);
        let changed = replacement.is_some();
        if let Some(new) = replacement {
            if body.signature != new.signature || body.role != new.role || body.access != new.access
            {
                return None;
            }
            local &= body.role == BodyRole::Ordinary && body.refs == new.refs;
            *body = new;
        } else if !shifts.is_empty() {
            for pc in &mut body.debug.origins {
                cancel.check().ok()?;
                if let Origin::Source { file, span } = &mut pc.origin
                    && let Some(ends) = shifts.get(file)
                {
                    affected = true;
                    for position in [&mut span.start, &mut span.end] {
                        let count = ends.partition_point(|(end, _)| end <= position);
                        if count > 0 {
                            let (old, new) = ends[count - 1];
                            *position = new.checked_add(position.checked_sub(old)?)?;
                        }
                    }
                }
            }
        }
        if let Some(&(index, new)) = owners.get(body.identity.declaration.module()) {
            affected = true;
            let input = if changed {
                new
            } else {
                &image.modules[index].constants
            };
            pools.get_mut(&index)?.remap(body, input, changed, cancel)?;
        } else if changed {
            return None;
        }
        if affected {
            dirty.push(slot);
        }
    }
    if !replacements.is_empty() {
        return None;
    }
    drop(owners);
    let mut offsets = HashMap::new();
    for (index, pool) in pools {
        let constants = &mut image.modules[index].constants;
        let mut next = pool.constants.finish();
        offsets.insert(index, (pool.suffix, next.len()));
        next.extend(constants.drain(pool.suffix..));
        *constants = next;
    }
    for module in &mut image.modules {
        cancel.check().ok()?;
        for export in &mut module.exports {
            if let ExportTarget::Constant(row) = &mut export.target
                && let Some(&(old, new)) = offsets.get(&row.owner.index())
            {
                row.index = new
                    .checked_add((row.index as usize).checked_sub(old)?)?
                    .try_into()
                    .ok()?;
            }
        }
    }
    Some(local.then_some(dirty))
}
