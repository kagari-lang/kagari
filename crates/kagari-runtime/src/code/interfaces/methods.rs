//! The application in a box survives adoption. Its method ordinals
//! select bindings in the adopted publication, even across batches.
use super::{InterfaceTables, InterfaceTarget};
use crate::code::{ActiveSlot, ClosureTarget, LinkError, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, jit::JitBody};

#[derive(Debug, Default)]
pub(crate) struct MethodTable {
    pub(crate) rows: Box<[usize]>,
    pub(crate) slots: Box<[u32]>,
}

impl MethodTable {
    pub(in crate::code) fn link(
        tables: &InterfaceTables,
        active: &[ActiveSlot],
        projected: &mut [Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        if projected.is_empty() || EXECUTION_CANCELLATION {
            return Ok(Self::default());
        }
        let mut rows = Vec::with_capacity(tables.applications.len());
        let mut slots = Vec::new();
        // Every named or generated method owns a distinct wire body.
        // Reserve one final null binding for non-script targets.
        let missing = projected.len() as u32;
        let mut next = active.len() as u32;
        for app in &tables.applications {
            poll(cancel)?;
            rows.push(slots.len());
            for &target in &app.targets {
                poll(cancel)?;
                let slot = match target {
                    InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
                        let wire = active[slot.index()].body.index();
                        if let Some(body) = &mut projected[wire as usize] {
                            body.export_leaf = Some(slot.index() as u32);
                        }
                        slot.index() as u32
                    }
                    InterfaceTarget::Script(ClosureTarget::Exact(body)) => projected
                        [body.index() as usize]
                        .as_mut()
                        .map_or(missing, |body| {
                            *body.export_leaf.get_or_insert_with(|| {
                                let slot = next;
                                next += 1;
                                slot
                            })
                        }),
                    InterfaceTarget::Native(_) => missing,
                };
                slots.push(slot);
            }
        }
        Ok(Self {
            rows: rows.into_boxed_slice(),
            slots: slots.into_boxed_slice(),
        })
    }
}
