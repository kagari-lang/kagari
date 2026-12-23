//! Reassemble an unchanged demand closure. Reassign module-local pool slots
//! in cold emission order. A change in instruction width needs normal assembly.

use super::metadata::Constants;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Function, Patch},
    program::{CompactFunction, CompactProgram, Origin, TypedConstant, contract::ExportTarget},
    word::{Opcode, Operands, decode_at, encode},
};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) struct Document {
    pub length: u32,
    pub fingerprint: [u8; 32],
    // Pairs of old and current body ends in physical document coordinates.
    pub ends: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Pool {
    constants: Constants,
    // Export rows follow all interned instruction operands.
    suffix: usize,
}

impl Pool {
    fn remap(
        &mut self,
        function: &mut CompactFunction,
        input: &[TypedConstant],
        cancel: &CancellationToken,
    ) -> Option<()> {
        let mut pc = 0;
        while pc < function.words.len() {
            cancel.check().ok()?;
            let ins = decode_at(&function.words, pc).ok()?;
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

pub(crate) fn assemble(
    mut image: CompactProgram,
    patch: Patch,
    edits: &BTreeMap<String, Document>,
    cancel: &CancellationToken,
) -> Option<CompactProgram> {
    let documents = &mut image.source_manifest.as_mut()?.documents;
    let mut shifts = HashMap::new();
    let mut files = HashMap::new();
    for (index, doc) in documents.iter_mut().enumerate() {
        cancel.check().ok()?;
        if let Some(edit) = edits.get(&doc.uri) {
            if files.insert(doc.uri.clone(), index as u32).is_some() {
                return None;
            }
            doc.byte_length = edit.length;
            doc.fingerprint = edit.fingerprint;
            if edit.ends.iter().any(|(old, new)| old != new) {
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
    for body in &mut image.functions {
        cancel.check().ok()?;
        let replacement = replacements.remove(&body.identity);
        let changed = replacement.is_some();
        if let Some(new) = replacement {
            if body.signature != new.signature || body.role != new.role || body.access != new.access
            {
                return None;
            }
            *body = new;
        } else if !shifts.is_empty() {
            for pc in &mut body.debug.origins {
                if let Origin::Source { file, span } = &mut pc.origin
                    && let Some(ends) = shifts.get(file)
                {
                    for position in [&mut span.start, &mut span.end] {
                        let count = ends.partition_point(|(end, _)| end <= position);
                        if count > 0 {
                            let (old, new) = ends[count - 1];
                            *position = new.checked_add(*position - old)?;
                        }
                    }
                }
            }
        }
        if let Some(&(index, new)) = owners.get(body.identity.declaration.module()) {
            let input = if changed {
                new
            } else {
                &image.modules[index].constants
            };
            pools.get_mut(&index)?.remap(body, input, cancel)?;
        } else if changed {
            return None;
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
    Some(image)
}
