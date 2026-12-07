use std::{slice, sync::Arc};

use kagari_bytecode::compact::word::ResultSlot;
use kagari_exec::ids::FunctionRef;

use crate::kernel::{
    code::{PreparedFunc, ProgramImage},
    heap::GcSlot,
};

use super::{CallFrame, Execution, Fault, Limits, ReturnTo, Scratch, TAIL_ELIDED_BIT};

pub(super) struct CallWindow {
    outgoing: [usize; 2],
    arguments: [usize; 2],
}

pub(super) struct Captures<'a> {
    pub(super) refs: &'a [GcSlot],
    pub(super) scalars: &'a [u64],
}

pub(super) enum CallPrefix<'a> {
    None,
    Closure(Captures<'a>),
    Interface(GcSlot),
}

pub(super) struct ScriptCall<'a> {
    pub(super) function: FunctionRef,
    pub(super) body: &'a PreparedFunc,
    pub(super) retained: Option<Arc<ProgramImage>>,
    pub(super) prefix: CallPrefix<'a>,
}

impl Execution<'_> {
    pub(super) fn call(
        &mut self,
        caller: CallFrame,
        function: FunctionRef,
        bases: [u32; 2],
        result: ResultSlot,
    ) -> Result<(), Fault> {
        let window = self.call_window(caller, bases);
        // This includes direct calls executed by a retained initializer or closure.
        let body = self
            .image
            .function(function)
            .expect("linked current call target");
        if self.can_reuse_tail(caller, function, body) {
            let start = window.arguments[1];
            let count = body.scalar_param_count;
            if count != 0 {
                // Same frame, so the verified outgoing snapshot already has
                // all arguments in parallel-assignment order.
                self.scratch
                    .scalars
                    .copy_within(start..start + count, caller.scalar_base as usize);
            }
            let frame = self.scratch.frames.last_mut().expect("active tail frame");
            frame.pc = body.entry_pc;
            frame.destination |= TAIL_ELIDED_BIT;
            return Ok(());
        }
        stage_call(
            self.scratch,
            window,
            ScriptCall {
                function,
                body,
                retained: None,
                prefix: CallPrefix::None,
            },
            result,
            self.limits,
        )
    }

    fn can_reuse_tail(&self, caller: CallFrame, target: FunctionRef, body: &PreparedFunc) -> bool {
        #[cfg(test)]
        if self.before_instruction.is_some() {
            return false;
        }
        // A current-image frame uses the target image's unique body at this
        // slot. A retained frame must enter the newly selected body normally.
        caller.image == 0
            && caller.function == target
            && body.is_self_tail_call(caller.pc)
            && body.total_refs == 0
            && body.max_out_refs == 0
            && matches!(caller.destination(), ReturnTo::Caller(_))
    }

    pub(super) fn call_window(&self, caller: CallFrame, bases: [u32; 2]) -> CallWindow {
        let from = self.body(caller);
        let r = caller.ref_base as usize;
        let s = caller.scalar_base as usize;
        CallWindow {
            outgoing: [r + from.total_refs, s + from.total_scalars],
            arguments: [r + bases[0] as usize, s + bases[1] as usize],
        }
    }
}

/// Reserve both banks, the frame, and its exact image lease before moving any
/// staged arguments. This is the same admission path for direct and dynamic calls.
pub(super) fn stage_call(
    scratch: &mut Scratch,
    window: CallWindow,
    target: ScriptCall<'_>,
    result: ResultSlot,
    limits: Limits,
) -> Result<(), Fault> {
    let mut users = [target.body.ref_param_count, target.body.scalar_param_count];
    let (prefix_refs, prefix_scalars): (&[_], &[_]) = match &target.prefix {
        CallPrefix::None => (&[], &[]),
        CallPrefix::Closure(captures) => (captures.refs, captures.scalars),
        CallPrefix::Interface(receiver) => {
            // A method signature counts `self` as an ordinary ref parameter,
            // but the interface call stages only user arguments.
            users[0] -= 1;
            (slice::from_ref(receiver), &[])
        }
    };
    let base = |bank: usize| {
        if users[bank] == 0 {
            window.outgoing[bank]
        } else {
            window.arguments[bank]
        }
    };
    let [ref_base, scalar_base] = [base(0), base(1)];
    let retain = target.retained.is_some();
    let frame = CallFrame::new(
        target.function,
        target.body.entry_pc,
        scratch.image_index(retain)?,
        [ref_base, scalar_base],
        ReturnTo::Caller(result),
    )?;
    let [refs, scalars] = frame.bank_ends(target.body)?;
    scratch.reserve(refs, scalars, retain, limits)?;

    scratch.refs.resize(refs, GcSlot::NULL);
    scratch.scalars.resize(scalars, 0);
    // Captures or the unboxed self precede the staged user arguments. Shift
    // only after reservation, then install the independently rooted prefix.
    // No collecting or fallible work occurs in this handoff.
    bind_prefix(&mut scratch.refs, ref_base, users[0], prefix_refs);
    bind_prefix(&mut scratch.scalars, scalar_base, users[1], prefix_scalars);
    scratch.refs[window.outgoing[0]..ref_base].fill(GcSlot::NULL);
    scratch.refs[ref_base + prefix_refs.len() + users[0]..].fill(GcSlot::NULL);
    if let Some(image) = target.retained {
        scratch.images.push(image);
    }
    scratch.frames.push(frame);
    Ok(())
}

fn bind_prefix<T: Copy>(bank: &mut [T], base: usize, users: usize, captures: &[T]) {
    if !captures.is_empty() {
        let end = base + captures.len();
        bank.copy_within(base..base + users, end);
        bank[base..end].copy_from_slice(captures);
    }
}
