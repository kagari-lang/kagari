//! Non-collecting installed operations borrow the current VM registers.
use super::numeric;
use crate::{
    code::PreparedFunc,
    heap::{GcHeap, GcSlot},
    native::binding::{NativeInvoker, PreparedNativeCall, ScalarPrimitive},
    vm::{
        Fault, Returned,
        arrays::{array_fault, tail_index},
        check_execution_cancel,
        frame::clear_arguments,
        scratch::Registers,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::read::PreparedInstruction;

impl ScalarPrimitive {
    /// # Safety
    /// Both windows must be live for the selected adapter in this heap.
    #[inline]
    pub(super) unsafe fn transfer(
        self,
        heap: &GcHeap,
        refs: &[GcSlot],
        scalars: &[u64],
        [r, s]: [usize; 2],
    ) -> Result<u64, Fault> {
        match self {
            Self::Numeric(method) => numeric::evaluate(method, &scalars[s..]),
            Self::StringLength => Ok(unsafe { heap.string(refs[r]) }?.len() as u64),
            Self::ArrayLength => Ok(unsafe { heap.array_len(refs[r]) }? as u64),
            Self::Read(_) => {
                let index = tail_index(scalars[s])?;
                unsafe { heap.array_scalar(refs[r], index) }.map_err(array_fault)
            }
        }
    }
}

impl Registers<'_> {
    /// The active image selected this sealed operation. A successful
    /// transfer cannot grow the banks, collect, suspend or call script.
    #[inline]
    pub(in crate::vm) fn try_native(
        &mut self,
        heap: &mut GcHeap,
        linked: &PreparedNativeCall,
        instruction: &PreparedInstruction,
        body: &PreparedFunc,
        cancel: &CancellationToken,
    ) -> Result<bool, Fault> {
        let bases = [instruction.a() as usize, instruction.b() as usize];
        let value = match linked.invoker {
            NativeInvoker::Scalar(operation) => {
                check_execution_cancel(cancel)?;
                // SAFETY: only the selected adapter interprets the caller's
                // verified live arguments. No pointer survives this borrow.
                let result = unsafe { operation.transfer(heap, self.refs, self.scalars, bases) };
                clear_arguments(self.refs, body);
                check_execution_cancel(cancel)?;
                Returned::Scalar(result?)
            }
            NativeInvoker::Buffer(buffer) if buffer.is_transfer() => {
                check_execution_cancel(cancel)?;
                // SAFETY: same live windows. Destructive transfers have no exit poll.
                let result = unsafe {
                    buffer.transfer(heap, &self.refs[bases[0]..], &self.scalars[bases[1]..])
                };
                clear_arguments(self.refs, body);
                let returned = result?;
                if matches!(returned, Returned::Ref(_)) {
                    check_execution_cancel(cancel)?;
                }
                returned
            }
            _ => return Ok(false),
        };
        let result = instruction.direct_result().expect("verified Native result");
        self.commit_result(heap, body.values.as_deref(), result, value)?;
        Ok(true)
    }
}
