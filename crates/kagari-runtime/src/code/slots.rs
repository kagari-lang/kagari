//! Assign stable named slots and check their lineage-wide call contracts.

use rpds::VectorSync;
use std::collections::{HashMap, HashSet};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{CompactProgram, contract::BodyRole};
use kagari_exec::ids::FunctionRef;

use super::{
    ActiveSlot, BodyIndex, ClosureTarget, LinkError, PreparedFunc, SlotPlan, StagedProgram,
    WireSlots, poll,
};

impl SlotPlan {
    pub(super) fn new(
        program: &CompactProgram,
        previous: Option<&StagedProgram>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let count = program.functions.len();
        let mut by_identity = HashMap::new();
        let mut wire_to_stable = Vec::new();
        wire_to_stable
            .try_reserve_exact(count)
            .map_err(|_| LinkError::Allocation("wire slots"))?;
        wire_to_stable.resize(count, None);
        let inherited = previous.map_or(0, |base| base.image.code.dispatch().active_funcs.len());
        let mut stable_to_body = Vec::new();
        stable_to_body
            .try_reserve_exact(inherited)
            .map_err(|_| LinkError::Allocation("stable slots"))?;
        stable_to_body.resize(inherited, None);
        for (wire, body) in program.functions.iter().enumerate() {
            poll(cancel)?;
            if body.role != BodyRole::Ordinary {
                continue;
            }
            let body_index = u32::try_from(wire).map_err(|_| LinkError::FunctionSlotLimit)?;
            let linked_body = Some(BodyIndex::new(body_index));
            let slot = if let Some((base, slot)) =
                previous.and_then(|base| base.function_ref(&body.identity).map(|slot| (base, slot)))
            {
                let old = base.image.function(slot).expect("inherited named slot");
                if old.signature != body.signature {
                    return Err(LinkError::IncompatibleSignature { slot });
                }
                stable_to_body[slot.index()] = linked_body;
                slot
            } else {
                let index = u32::try_from(stable_to_body.len())
                    .map_err(|_| LinkError::FunctionSlotLimit)?;
                stable_to_body
                    .try_reserve(1)
                    .map_err(|_| LinkError::Allocation("stable slots"))?;
                let slot = FunctionRef::new(index as usize);
                stable_to_body.push(linked_body);
                slot
            };
            by_identity
                .try_reserve(1)
                .map_err(|_| LinkError::Allocation("function identity index"))?;
            by_identity.insert(body.identity.clone(), slot);
            wire_to_stable[wire] = Some(slot);
        }
        Ok(Self {
            by_identity,
            inherited,
            wire_to_stable,
            stable_to_body,
        })
    }

    pub(super) fn inherited_named(
        &self,
        previous: Option<&StagedProgram>,
        cancel: &CancellationToken,
    ) -> Result<HashSet<FunctionRef>, LinkError> {
        let mut named = HashSet::new();
        let Some(base) = previous else {
            return Ok(named);
        };
        let mut remember = |slot: usize| {
            if let Some(body) = self.stable_to_body[slot] {
                named.insert(FunctionRef::new(body.index() as usize));
            }
        };
        for (slot, active) in base.image.code.dispatch().active_funcs.iter().enumerate() {
            poll(cancel)?;
            if active.named_callable {
                remember(slot);
            }
        }
        // An export can be redirected to an equivalent declaration. Old
        // NamedEntry handles still select the original stable slot. As in
        // bind_export, only a closed, non-generic identity can be bound.
        for identity in base.reload.facts.exports.bindings() {
            poll(cancel)?;
            if let Some(slot) = base.function_ref(&identity) {
                remember(slot.index());
            }
        }
        Ok(named)
    }

    pub(super) fn active_slots(
        &self,
        previous: Option<&StagedProgram>,
        image_id: u64,
        bodies: &[PreparedFunc],
        named: &HashSet<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<Box<[ActiveSlot]>, LinkError> {
        self.stable_to_body
            .iter()
            .enumerate()
            .map(|(slot, body)| {
                poll(cancel)?;
                let body = body.ok_or_else(|| LinkError::MissingFunction {
                    slot: FunctionRef::new(slot),
                })?;
                let prior = previous.and_then(|base| {
                    let code = &base.image.code;
                    Some((code.dispatch().active_funcs.get(slot)?, code))
                });
                // A retained caller may skip any number of publications.
                // Once a slot changes transport, a slot-only lookup can no
                // longer prove compatibility with all earlier callers.
                let uniform_transport = prior.is_none_or(|(active, code)| {
                    active.uniform_transport
                        && code
                            .function(FunctionRef::new(slot))
                            .expect("inherited body")
                            .transport()
                            == bodies[body.index() as usize].transport()
                });
                Ok(ActiveSlot {
                    unit: None,
                    body,
                    uniform_transport,
                    named_callable: named.contains(&FunctionRef::new(body.index() as usize)),
                    introduced_in: prior.map_or(image_id, |(active, _)| active.introduced_in),
                })
            })
            .collect()
    }
}

impl ClosureTarget {
    pub(super) fn link(slots: &WireSlots, wire: FunctionRef) -> Self {
        slots[wire.index()].map_or_else(
            || ClosureTarget::Exact(BodyIndex::from_wire(wire)),
            ClosureTarget::Named,
        )
    }
}

// Keep a page contiguous. VectorSync shares the radix tree above it and
// copies just one path when a private draft first edits a shared page.
const PAGE: usize = 64;

#[derive(Debug, Clone, Default)]
pub(super) struct BindingPages(VectorSync<Vec<ActiveSlot>>);

impl BindingPages {
    pub(super) fn from_slots(
        slots: Box<[ActiveSlot]>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut result = Self::default();
        for slot in slots {
            poll(cancel)?;
            result.push(slot)?;
        }
        Ok(result)
    }

    pub(super) fn len(&self) -> usize {
        self.0
            .last()
            .map_or(0, |last| (self.0.len() - 1) * PAGE + last.len())
    }

    pub(super) fn get(&self, slot: usize) -> Option<&ActiveSlot> {
        self.0.get(slot / PAGE)?.get(slot % PAGE)
    }

    #[cfg(any(test, feature = "patch-tests"))]
    pub(super) fn get_mut(&mut self, slot: usize) -> Option<&mut ActiveSlot> {
        self.0.get_mut(slot / PAGE)?.get_mut(slot % PAGE)
    }

    fn iter(&self) -> impl Iterator<Item = &ActiveSlot> {
        self.0.iter().flatten()
    }

    pub(super) fn push(&mut self, slot: ActiveSlot) -> Result<(), LinkError> {
        if self.0.last().is_none_or(|page| page.len() == PAGE) {
            self.0.push_back_mut(Vec::new());
        }
        let page = self.0.get_mut(self.0.len() - 1).expect("last binding page");
        page.try_reserve(1)
            .map_err(|_| LinkError::Allocation("binding page"))?;
        page.push(slot);
        Ok(())
    }
}
