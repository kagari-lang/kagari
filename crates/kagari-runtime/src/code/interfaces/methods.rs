//! The application in a box survives adoption. Its method ordinals
//! select bindings in the adopted publication, even across batches.
use super::{InterfaceLink, InterfaceTables, InterfaceTarget};
use crate::code::{ActiveSlot, ClosureTarget, LinkError, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{program::CompactModule, verify::VerifiedVTableAbi};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, jit::JitBody};

#[derive(Debug, Default)]
pub(crate) struct MethodTable {
    pub(crate) rows: Box<[usize]>,
}

impl InterfaceLink<'_> {
    pub(in crate::code) fn method_table(
        &self,
        modules: &[CompactModule],
        abis: &[Vec<VerifiedVTableAbi>],
        tables: &InterfaceTables,
        active: &[ActiveSlot],
        projected: &mut [Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<MethodTable, LinkError> {
        if projected.is_empty() || EXECUTION_CANCELLATION {
            return Ok(MethodTable::default());
        }
        // Only physical suppliers own rows. Even a retained caller with
        // no corresponding current call site can use the verified ancestry.
        let entries = modules.iter().zip(abis).flat_map(|(module, abis)| {
            let ids = &self.vtables[&module.identity];
            ids.iter()
                .zip(abis)
                .map(move |(&id, abi)| (id as usize, ids, abi))
        });
        // Each row has ancestor bases at negative offsets and binding
        // slots at nonnegative offsets. Assign bases before resolving
        // references so supplier order and lineage order can differ.
        let mut rows = vec![0; tables.applications.len()];
        let mut offset = rows.len();
        for (id, _, abi) in entries.clone() {
            poll(cancel)?;
            if abi.supplier.is_none() {
                rows[id] = offset + abi.ancestors.len();
                offset = rows[id] + tables.applications[id].targets.len();
            }
        }
        rows.reserve_exact(offset - rows.len());
        // Every named or generated method owns a distinct wire body.
        // Reserve one final null binding for non-script targets.
        let mut next = active.len() as u32;
        for (id, ids, abi) in entries {
            poll(cancel)?;
            if abi.supplier.is_some() {
                continue;
            }
            for &ancestor in abi.ancestors.iter().rev() {
                poll(cancel)?;
                let application = ids[ancestor as usize];
                rows.push(rows[application as usize]);
            }
            for &target in &tables.applications[id].targets {
                poll(cancel)?;
                rows.push(binding(target, active, projected, &mut next));
            }
        }
        Ok(MethodTable {
            rows: rows.into_boxed_slice(),
        })
    }
}

fn binding(
    target: InterfaceTarget,
    active: &[ActiveSlot],
    projected: &mut [Option<JitBody>],
    next: &mut u32,
) -> usize {
    let missing = projected.len();
    match target {
        InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
            let binding = &active[slot.index()];
            if !binding.uniform_transport {
                return missing;
            }
            let wire = binding.body.index();
            if let Some(body) = &mut projected[wire as usize] {
                body.export_leaf = Some(slot.index() as u32);
            }
            slot.index()
        }
        InterfaceTarget::Script(ClosureTarget::Exact(body)) => {
            let Some(body) = &mut projected[body.index() as usize] else {
                return missing;
            };
            *body.export_leaf.get_or_insert_with(|| {
                let slot = *next;
                *next += 1;
                slot
            }) as usize
        }
        InterfaceTarget::Native(_) => missing,
    }
}
