//! Stable storage and per-cell publication compatibility. Index assignment is
//! independent of the ordering of descriptors in a new package.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    evidence::Cell,
    program::{CompactProgram, contract::Static},
};
use kagari_exec::statics::StaticDescriptor;
use rpds::{HashTrieMapSync, VectorSync};
use std::sync::Arc;

use super::{
    BodyIndex, BodyRef, Descriptors, LinkError, Selection, StagedProgram, StaticBinding, Unit, poll,
};

#[derive(Debug)]
pub(super) struct StaticSlots(HashTrieMapSync<Cell, u16>);

impl StaticSlots {
    pub(super) fn link(
        program: &CompactProgram,
        base: Option<&StagedProgram>,
        cancel: &CancellationToken,
    ) -> Result<(Self, Vec<StaticBinding>), LinkError> {
        let mut slots = base
            .map(|base| base.reload.static_slots.0.clone())
            .unwrap_or_default();
        let mut additions = Vec::new();
        for module in &program.modules {
            for cell in &module.statics {
                poll(cancel)?;
                let key = Cell::from(cell);
                if slots.contains_key(&key) || cell.contract.supplier != module.identity {
                    continue;
                }
                let slot = next_slot(slots.size())?;
                additions
                    .try_reserve(1)
                    .map_err(|_| LinkError::Allocation("static additions"))?;
                additions.push(StaticDescriptor {
                    contract: cell.contract.clone(),
                    initializer: BodyIndex::from_wire(cell.initializer),
                });
                slots.insert_mut(key, slot);
            }
        }
        Ok((Self(slots), additions))
    }

    pub(super) fn slot(&self, cell: &Static) -> u16 {
        self.0[&Cell::from(cell)]
    }
}

/// A committed slot always names the first supplier, even in an actor born later.
pub(super) fn install(
    previous: Option<&StagedProgram>,
    additions: impl IntoIterator<Item = StaticBinding>,
    units: &[Arc<Unit>],
    descriptors: &Arc<Descriptors>,
    cancel: &CancellationToken,
) -> Result<VectorSync<StaticDescriptor<Selection>>, LinkError> {
    let mut slots = previous
        .map(|base| base.image.statics.clone())
        .unwrap_or_default();
    for binding in additions {
        poll(cancel)?;
        slots.push_back_mut(StaticDescriptor {
            contract: binding.contract,
            initializer: Selection {
                body: BodyRef {
                    unit: units[binding.initializer.0 as usize].clone(),
                    local: binding.initializer,
                },
                descriptors: descriptors.clone(),
            },
        });
    }
    Ok(slots)
}

fn next_slot(count: usize) -> Result<u16, LinkError> {
    u16::try_from(count).map_err(|_| LinkError::StaticSlotLimit)
}

#[cfg(test)]
mod tests {
    use super::{LinkError, next_slot};

    #[test]
    fn last_addressable_static_slot_is_u16_max() {
        let last = usize::from(u16::MAX);
        assert_eq!(next_slot(last), Ok(u16::MAX));
        assert_eq!(next_slot(last + 1), Err(LinkError::StaticSlotLimit));
    }
}
