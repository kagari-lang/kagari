//! Stress-only exits from verified, active allocations. No permission lives
//! in the actor. A miss immediately follows the poll for the same site.
use std::ffi::c_void;

use kagari_bytecode::{
    verify::groups::Action,
    word::{Opcode, ResultSlot},
};
use kagari_exec::{
    abi::native_call::{JIT_STATUS_INVALID_RUNTIME, JIT_STATUS_OK},
    declarations::native::BufferMethod,
    heap::ArrayKind,
    jit::{
        origins::Transition,
        preflight::{READY, Shape, UNSPLIT},
    },
};

use super::{Invocation, leaf};
use crate::{
    code::{ClosureTarget, aggregate::AggregateSite},
    heap::{GcError, GcHeap, arrays::ArrayInit},
    native::binding::NativeInvoker,
    vm::{Execution, Fault, aggregate::TailAllocation, arrays::allocation_fault, roots::RootSite},
};

/// The emitter supplies either both physical tail counts or the original
/// length. A rejected length precedes the ordinary allocation poll.
pub(super) unsafe extern "C" fn probe(
    runtime: *mut c_void,
    shape: Shape,
    kind: ArrayKind,
    size: u64,
) -> usize {
    // SAFETY: same exclusive noncollecting loan as reserve.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    leaf(state, |state| {
        let heap = &mut *state.execution.heap;
        let bytes = match shape {
            Shape::StringSlice => GcHeap::upcoming_slice_bytes(size),
            Shape::Tail => heap
                .upcoming_tail_bytes(size as u16 as usize, (size >> 16) as usize)
                .ok(),
            Shape::Array | Shape::Buffer => u32::try_from(size)
                .ok()
                .filter(|&n| kind != ArrayKind::Never || n == 0)
                // allocate_array polls with zero before reporting layout overflow.
                .map(|n| heap.upcoming_array_bytes(kind, n).unwrap_or(0)),
        };
        let Some(bytes) = bytes else {
            return Some(UNSPLIT);
        };
        Some(if heap.try_unselected(bytes) {
            READY
        } else {
            bytes
        })
    })
}

pub(super) unsafe extern "C" fn stop(runtime: *mut c_void, pc: usize, bytes: usize) -> i32 {
    // SAFETY: the exit stub captured this mapped stop and all inputs.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    let Ok(word) = u32::try_from(pc) else {
        return JIT_STATUS_INVALID_RUNTIME;
    };
    let ceiling = state.banks.ceiling;
    let mut traced = false;
    let status = state.helper(Some(Transition::Effect(word)), |e, _, _| {
        let frame = *e.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        if frame.image != 0 {
            return Err(Fault::InvalidEntry);
        }
        let body = e.image.code.resolved(frame.body).function();
        e.publish_site(body.exec_pc(pc), RootSite::Inputs);
        if bytes == READY {
            let result = e.finish_claim();
            let end = e.heap.live_bytes();
            let stats = e
                .heap
                .stress
                .as_mut()
                .ok_or(Fault::InvalidEntry)?
                .counters();
            stats.fallback += 1;
            if end > ceiling {
                stats.over_limit += 1;
            }
            result?;
        } else {
            // SAFETY: the stopped frame and suspended callers publish the
            // before set. The destination has not been defined yet.
            traced = e
                .heap
                .stress
                .as_ref()
                .is_some_and(|stress| stress.needs_roots());
            let result = unsafe { e.poll_heap(bytes) };
            if matches!(result, Err(Fault::Heap(GcError::LimitExceeded))) {
                e.heap
                    .stress
                    .as_mut()
                    .ok_or(Fault::InvalidEntry)?
                    .counters()
                    .over_limit += 1;
            }
            let (op, _) = body.native_site(body.exec_pc(pc));
            // A failed slice admission still passes its Native exit check.
            // Buffer keeps the original order on allocation failure.
            if op.opcode() == Opcode::CallNative && (result.is_ok() || e.can_copy_slice(frame, op))
            {
                e.check_cancel()?;
            }
            result?;
        }
        Ok(JIT_STATUS_OK)
    });
    state.banks.stress_traced = usize::from(traced) * size_of::<usize>();
    status
}

impl Execution<'_> {
    /// Recover only a clean miss. Selection, charge and registration still
    /// belong to the normal heap owners. Never dispatch another poll here.
    fn finish_claim(&mut self) -> Result<(), Fault> {
        let frame = *self.scratch.frames.last().ok_or(Fault::InvalidEntry)?;
        let owner = self.image.code.resolved(frame.body);
        let body = owner.function();
        let (op, transfer) = body.native_site(frame.pc);
        let ext = op.extension();
        let mut bases = [op.a(), op.b()];
        if let Some(Action::Window { base, keep_refs }) = transfer {
            bases = [if keep_refs { op.a() } else { 0 }, base.into()];
        }
        let r = frame.ref_base as usize;
        let s = frame.scalar_base as usize;
        let count = |slot: u32| {
            u32::try_from(self.scratch.scalars[s + slot as usize]).map_err(|_| Fault::ArrayTooLong)
        };
        let unpolled = |_: &mut _, _| Ok::<_, Fault>(());
        match op.opcode() {
            Opcode::MakeClosure => {
                self.construct_closure::<false>(frame, op.c(), bases, ClosureTarget::decode(op))
            }
            Opcode::MakeStruct | Opcode::MakeEnum => {
                let (tag, counts) = match body.aggregate_site(ext.bits()) {
                    AggregateSite::Construct { tag, counts } => (tag, counts),
                    AggregateSite::Mapped(storage) if transfer.is_some() => (0, storage.counts),
                    AggregateSite::BoxEdge { tag } => (tag, [1, 0]),
                    _ => return Err(Fault::InvalidEntry),
                };
                let allocation = if op.opcode() == Opcode::MakeStruct {
                    TailAllocation::Struct(owner.descriptors.epoch())
                } else {
                    TailAllocation::Ordinary(tag)
                };
                let object = self.finish_tail(frame, bases, allocation, counts)?;
                self.publish_tail(frame, op.c(), object);
                Ok(())
            }
            Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef => {
                let n = count(op.c())?;
                let init = if op.opcode() == Opcode::ArrayRepeatScalar {
                    let kind = body.array_storage(op.a()).physical();
                    let seed = self.scratch.scalars[s + op.b() as usize];
                    ArrayInit::RepeatScalar(kind, seed, n)
                } else {
                    let seed = self.scratch.refs[r + op.b() as usize];
                    self.reject_host_storage(&[seed])?;
                    ArrayInit::RepeatRef(seed, n)
                };
                // SAFETY: the verified seed is a checked scalar or a still-rooted
                // reference. Only the destination is committed, even if aliased.
                let array =
                    unsafe { self.heap.init_array(init, unpolled) }.map_err(allocation_fault)?;
                self.scratch.refs[r + op.a() as usize] = array;
                Ok(())
            }
            Opcode::MakeArrayRef => {
                // Group literals retain the logical reference opcode. The
                // verified transfer selects their physical scalar window.
                let n = ext.bits() as usize;
                let init = match transfer {
                    Some(Action::ArrayLiteral { base, .. }) => {
                        let start = s + usize::from(base);
                        ArrayInit::Wide(
                            self.scratch.scalars[start..start + n * 2]
                                .as_chunks::<2>()
                                .0,
                        )
                    }
                    None => {
                        let start = r + op.b() as usize;
                        let edges = &self.scratch.refs[start..start + n];
                        self.reject_host_storage(edges)?;
                        ArrayInit::Refs(edges)
                    }
                    _ => return Err(Fault::InvalidEntry),
                };
                // SAFETY: linked fixed literals have complete, published tails.
                let array = unsafe { self.heap.init_array(init, unpolled) }?;
                self.publish_tail(frame, op.a(), array);
                Ok(())
            }
            Opcode::CallNative if self.can_copy_slice(frame, op) => {
                self.finish_slice::<false>(frame, op)
            }
            Opcode::CallNative => {
                let linked = self.image.native_call(ext.function_target());
                let NativeInvoker::Buffer(buffer) = &linked.invoker else {
                    return Err(Fault::InvalidEntry);
                };
                let Some(ResultSlot::Ref(dst)) = op.direct_result() else {
                    return Err(Fault::InvalidEntry);
                };
                if buffer.operation != BufferMethod::New {
                    return Err(Fault::InvalidEntry);
                }
                let array = self
                    .heap
                    .alloc_array(buffer.storage.physical(), count(op.b())?, unpolled)
                    .map_err(allocation_fault)?;
                // The ordinary Native return checks after allocation and
                // before publishing the reference, including on a cold page.
                self.check_cancel()?;
                self.publish_tail(frame, dst, array);
                Ok(())
            }
            _ => Err(Fault::InvalidEntry),
        }
    }
}
