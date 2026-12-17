//! Assign stable named slots and check their lineage-wide call contracts.

use std::collections::{HashMap, HashSet, hash_map::Entry};

use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_bytecode::program::CompactProgram;
use kagari_exec::{
    decode_limits::MAX_FUNCTIONS, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
};

use super::{
    ActiveSlot, BodyIndex, ClosureTarget, LinkError, PreparedFunc, ReloadPlan, SlotPlan,
    StagedProgram, poll,
};

impl SlotPlan {
    pub(super) fn new(
        program: &CompactProgram,
        previous: Option<&StagedProgram>,
        plan: Option<&ReloadPlan>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let count = program.functions.len();
        let mut by_identity = HashMap::with_capacity(count);
        let mut wire_to_stable = vec![None; count];
        let inherited = previous.map_or(0, |base| base.image.code.active_funcs.len());
        let mut stable_to_body = vec![None; inherited];
        let mut stable_slots = HashMap::with_capacity(stable_to_body.len());
        if let Some((base, plan)) = previous.zip(plan) {
            for (identity, &slot) in &base.reload.slots {
                poll(cancel)?;
                let key = plan.previous.normalize(identity, cancel)?;
                if stable_slots.insert(key, Some(slot)).is_some() {
                    return Err(DefinitionReferenceError::InvalidContract.into());
                }
            }
        }
        for (wire, body) in program.functions.iter().enumerate() {
            poll(cancel)?;
            if body.identity.named_declaration().is_none() {
                continue;
            }
            let linked_body = Some(BodyIndex::new(wire as u32));
            let inherited = if let Some(plan) = plan {
                let key = plan.candidate.normalize(&body.identity, cancel)?;
                match stable_slots.entry(key) {
                    Entry::Vacant(entry) => {
                        entry.insert(None);
                        None
                    }
                    Entry::Occupied(mut entry) => Some(
                        entry
                            .get_mut()
                            .take()
                            .ok_or(DefinitionReferenceError::InvalidContract)?,
                    ),
                }
            } else {
                None
            };
            let slot = if let Some(slot) = inherited {
                let (base, plan) = previous.zip(plan).expect("comparison base");
                let old = base.image.function(slot).expect("inherited named slot");
                if !plan.equivalent(&old.signature, &body.signature, cancel)? {
                    return Err(LinkError::IncompatibleSignature { slot });
                }
                stable_to_body[slot.index()] = linked_body;
                slot
            } else {
                if stable_to_body.len() == MAX_FUNCTIONS {
                    return Err(LinkError::FunctionSlotLimit);
                }
                let slot = FunctionRef::new(stable_to_body.len());
                stable_to_body.push(linked_body);
                slot
            };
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
        for (slot, active) in base.image.code.active_funcs.iter().enumerate() {
            poll(cancel)?;
            if active.named_callable {
                remember(slot);
            }
        }
        // An export can be redirected to an equivalent declaration. Old
        // NamedEntry handles still select the original stable slot. As in
        // bind_export, only a closed, non-generic identity can be bound.
        let exports = base.reload.facts.exports();
        for declaration in exports.entry.iter().chain(
            exports
                .namespaces
                .values()
                .flat_map(|ns| ns.functions.values()),
        ) {
            poll(cancel)?;
            if let Some(slot) = base.function_ref(&ConcreteFunctionIdentity {
                declaration: declaration.clone(),
                arguments: Vec::new(),
                generated: None,
            }) {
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
                    Some((code.active_funcs.get(slot)?, code))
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
                    managed: None,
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
