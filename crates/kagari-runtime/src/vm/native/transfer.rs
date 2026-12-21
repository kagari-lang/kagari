//! Non-collecting installed operations borrow the current VM registers.
use super::numeric;
use crate::{
    code::PreparedFunc,
    heap::{GcHeap, GcSlot},
    native::binding::{
        INVALID_OFFSET, NativeFault, NativeInvoker, PreparedNativeCall, ScalarPrimitive,
    },
    scalar::Scalar,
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
use kagari_exec::jit::text::{self, CharQuery, TextQuery};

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
            Self::Character(query) => {
                let ch = char::decode(scalars[s])
                    .ok_or_else(|| NativeFault::InvalidScalar.into_fault())?;
                Ok(match query {
                    CharQuery::Code => ch as u64,
                    CharQuery::Utf8 => ch.len_utf8() as u64,
                    CharQuery::Utf16 => ch.len_utf16() as u64,
                    CharQuery::Ascii(set) => {
                        let i = ch as usize;
                        u64::from(i < 128 && (set[i / 64] >> (i % 64)) & 1 != 0)
                    }
                })
            }
            Self::Text(query) => {
                let source = unsafe { heap.string(refs[r]) }?;
                let offset = || usize::try_from(scalars[s]).ok();
                Ok(match query {
                    TextQuery::Empty => u64::from(source.is_empty()),
                    TextQuery::Count => source.chars().count() as u64,
                    TextQuery::Boundary => {
                        u64::from(offset().is_some_and(|i| source.is_char_boundary(i)))
                    }
                    TextQuery::Byte => u64::from(
                        *offset()
                            .and_then(|i| source.as_bytes().get(i))
                            .ok_or_else(|| INVALID_OFFSET.into_fault())?,
                    ),
                    TextQuery::Char => text::decode(source, scalars[s])
                        .ok_or_else(|| INVALID_OFFSET.into_fault())?
                        as u64,
                    TextQuery::StartsWith | TextQuery::EndsWith => {
                        let pattern = unsafe { heap.string(refs[r + 1]) }?;
                        u64::from(if query == TextQuery::StartsWith {
                            source.starts_with(pattern)
                        } else {
                            source.ends_with(pattern)
                        })
                    }
                })
            }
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
            NativeInvoker::Array(array) if array.is_move() => {
                check_execution_cancel(cancel)?;
                // SAFETY: move_slots validates both ranges before any store.
                let result = unsafe {
                    array.move_slots(heap, &self.refs[bases[0]..], &self.scalars[bases[1]..])
                };
                clear_arguments(self.refs, body);
                check_execution_cancel(cancel)?;
                result?;
                Returned::Unit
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
