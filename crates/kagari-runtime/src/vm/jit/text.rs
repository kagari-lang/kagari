//! Installed slice copies. Only the rooted effect may collect or attach storage.

use std::{ffi::c_void, slice, str};

use kagari_bytecode::word::{ResultSlot, read::PreparedInstruction};

use super::{Invocation, leaf};
use crate::{
    heap::storage::NativeBuilder,
    native::binding::{NativeInvoker, PreparedNativeResult, PreparedRefResult},
    vm::{CallFrame, Execution, Fault, check_execution_cancel},
};

pub(super) unsafe extern "C" fn copy_slice(
    runtime: *mut c_void,
    bytes: *const u8,
    len: usize,
) -> *mut u8 {
    // SAFETY: the active invocation lends its allocator exclusively. The
    // emitter checked both UTF-8 boundaries and reloaded the rooted source
    // after any preflight. No interior pointer survives this callback.
    let state = unsafe { &mut *runtime.cast::<Invocation<'_, '_>>() };
    leaf(state, |state| {
        let text = unsafe { str::from_utf8_unchecked(slice::from_raw_parts(bytes, len)) };
        let e = &mut *state.execution;
        e.heap.try_slice(text, state.banks.ceiling, || {
            check_execution_cancel(e.cancel).is_ok()
        })
    })
}

impl Execution<'_> {
    /// Retained frames and adapted results still use ordinary Native dispatch.
    pub(super) fn can_copy_slice(&self, frame: CallFrame, op: PreparedInstruction) -> bool {
        if frame.image != 0 || self.scratch.reentry_failure.is_some() {
            return false;
        }
        let linked = self.image.native_call(op.extension().function_target());
        matches!(linked.invoker, NativeInvoker::StringSlice(_))
            && matches!(
                linked.result,
                PreparedNativeResult::Ref {
                    encoding: PreparedRefResult::Direct(_),
                    vtable: None,
                }
            )
    }

    /// The emitter proved an allocating range on immutable text. Preserve
    /// Native placement (including individual blocks) on a clean miss.
    pub(super) fn finish_slice<const POLL: bool>(
        &mut self,
        frame: CallFrame,
        op: PreparedInstruction,
    ) -> Result<(), Fault> {
        let Some(ResultSlot::Ref(dst)) = op.direct_result() else {
            return Err(Fault::InvalidEntry);
        };
        self.check_cancel()?;
        let r = frame.ref_base as usize + op.a() as usize;
        let s = frame.scalar_base as usize + op.b() as usize;
        let start = self.scratch.scalars[s];
        let end = self.scratch.scalars[s + 1];
        let len = end
            .checked_sub(start)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 1)
            .ok_or(Fault::InvalidEntry)?;
        let draft = NativeBuilder::new_with_poll(len, |bytes| {
            if POLL {
                // SAFETY: the mapped effect publishes the before set,
                // including the outgoing String even on its last use.
                unsafe { self.poll_heap(bytes) }?;
            }
            Ok::<_, Fault>(())
        })
        .and_then(|mut builder| {
            // SAFETY: reacquire the live source from the refreshed window.
            let source = unsafe { self.heap.string(self.scratch.refs[r]) }?;
            builder.push(&source[start as usize..end as usize]);
            Ok(builder)
        });
        // As on ordinary Native return, cancellation wins over a failed
        // admission or fill, before committing a header or charge.
        self.check_cancel()?;
        let slot = self.heap.finish_native_string(draft?)?;
        self.publish_tail(frame, dst, slot);
        Ok(())
    }
}
