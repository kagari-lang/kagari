//! Assign stable named slots and check their lineage-wide call contracts.

use std::collections::{HashMap, HashSet};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{CompactProgram, contract::BodyRole};
use kagari_exec::ids::FunctionRef;

use super::{
    ActiveSlot, BodyIndex, ClosureTarget, LinkError, PreparedFunc, SlotPlan, StagedProgram, poll,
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
                        && code.body(active.body).expect("inherited body").transport()
                            == bodies[body.index() as usize].transport()
                });
                Ok(ActiveSlot {
                    body,
                    uniform_transport,
                    named_callable: named.contains(&FunctionRef::new(body.index() as usize)),
                    introduced_in: prior.map_or(image_id, |(active, _)| active.introduced_in),
                })
            })
            .collect()
    }

    pub(super) fn target(&self, wire: FunctionRef) -> ClosureTarget {
        self.wire_to_stable[wire.index()].map_or_else(
            || ClosureTarget::Exact(BodyIndex::from_wire(wire)),
            ClosureTarget::Named,
        )
    }
}
