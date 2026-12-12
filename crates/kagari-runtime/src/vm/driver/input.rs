//! Checked one-layer transfer of a cold Future into the actor scheduler.

use std::sync::Arc;

use kagari_types::ty::Ty;

use crate::{
    heap::{GcHeap, GcSlot, roots::Root},
    task::pair::PairPlan,
    vm::Fault,
};

use super::{
    ColdFuture, Phase, TaskOrigin,
    endpoint::Endpoint,
    join::owned::{ColdPair, PairPhase},
};

#[derive(Clone)]
pub(super) enum FutureInput {
    Script(GcSlot),
    Endpoint(GcSlot),
    Pair(GcSlot, Arc<PairPlan>),
}

impl FutureInput {
    /// The caller retains the initialized operand in this actor until commit.
    pub(super) fn validate(heap: &GcHeap, slot: GcSlot, output: &Ty) -> Result<Self, Fault> {
        if let Some((plan, _)) = heap.pair_future(slot) {
            return (&plan.output == output)
                .then(|| Self::Pair(slot, plan.clone()))
                .ok_or(Fault::InvalidEntry);
        }
        if let Some(pending) = heap.pending_future(slot) {
            return (pending.result() == output)
                .then_some(Self::Endpoint(slot))
                .ok_or(Fault::InvalidEntry);
        }
        // SAFETY: the caller holds this live Future operand in this actor.
        let (lease, body) = unsafe { heap.script_future(slot) }.ok_or(Fault::FutureClaimed)?;
        if &lease
            .body(body)
            .ok_or(Fault::InvalidEntry)?
            .signature
            .result
            != output
        {
            return Err(Fault::InvalidEntry);
        }
        Ok(Self::Script(slot))
    }

    pub(super) fn slot(&self) -> GcSlot {
        match *self {
            Self::Script(slot) | Self::Endpoint(slot) | Self::Pair(slot, _) => slot,
        }
    }

    /// Detach the selected callable before a managed admission claims the Future.
    pub(super) fn origin(&self, heap: &GcHeap) -> Option<TaskOrigin> {
        match *self {
            Self::Script(slot) => {
                // SAFETY: the caller still holds the validated cold operand.
                let (lease, body) = unsafe { heap.script_future(slot) }?;
                Some(TaskOrigin {
                    image_id: lease.image_id(),
                    epoch: lease.epoch(),
                    callable: lease.body(body)?.symbols.version.function.clone(),
                })
            }
            Self::Pair(slot, _) => heap.pair_future(slot).map(|(_, origin)| origin.clone()),
            Self::Endpoint(_) => None,
        }
    }

    /// # Safety
    /// All fallible preparation is complete. The prepared input is still live,
    /// rooted in this actor, and has not been claimed since validation.
    pub(super) unsafe fn commit(self, heap: &mut GcHeap, root: Root) -> Phase {
        match self {
            Self::Script(slot) => {
                // SAFETY: the caller holds the validated unclaimed Future.
                unsafe { ColdFuture::commit(heap, slot) };
                Phase::Cold(ColdFuture { slot, _root: root })
            }
            Self::Endpoint(slot) => {
                // SAFETY: the prepared endpoint is still cold and rooted.
                let pending =
                    unsafe { heap.claim_pending_future(slot) }.expect("prepared external Future");
                Phase::Endpoint(Endpoint::new(pending))
            }
            Self::Pair(slot, plan) => {
                // SAFETY: only transfer the outer layer; its rooted captures
                // remain cold until this branch is driven.
                unsafe { heap.reserve_pair_future(slot) };
                Phase::Pair(PairPhase::Cold(ColdPair::new(slot, root, plan)))
            }
        }
    }
}
