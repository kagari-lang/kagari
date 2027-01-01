//! Non-collecting installed operations borrow the current VM registers.
use super::numeric;
use crate::{
    code::PreparedFunc,
    heap::{GcHeap, GcSlot, storage::ShortLiteral},
    native::binding::{
        INVALID_OFFSET, NativeFault, NativeInvoker, PreparedNativeCall, PreparedNativeResult,
        PreparedRefResult, ScalarPrimitive,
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
use kagari_bytecode::{
    verify::layout::EnumStorage,
    word::{ResultSlot, read::PreparedInstruction},
};
use kagari_exec::{
    jit::text::{self, CharQuery, TextQuery},
    numeric_exec::method::IntegerMethodContract,
};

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
            Self::Leaf(leaf) => leaf
                .evaluate(&scalars[s..])
                .ok_or_else(|| NativeFault::InvalidScalar.into_fault()),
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
    #[inline(never)]
    pub(in crate::vm) fn try_native(
        &mut self,
        heap: &mut GcHeap,
        linked: &PreparedNativeCall,
        instruction: &PreparedInstruction,
        body: &PreparedFunc,
        no_reentry_failure: bool,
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
            NativeInvoker::SnapshotScalar(ref reader)
                if no_reentry_failure
                    && matches!(
                        linked.result,
                        PreparedNativeResult::Scalar | PreparedNativeResult::Unit
                    ) =>
            {
                check_execution_cancel(cancel)?;
                // SAFETY: the linked receiver is rooted in the outgoing bank.
                // The selector ends its heap loan before argument cleanup.
                let bits = unsafe { reader.read(heap, self.refs[bases[0]], &linked.payload_tags) };
                clear_arguments(self.refs, body);
                check_execution_cancel(cancel)?;
                let bits = bits.map_err(NativeFault::into_fault)?;
                if matches!(linked.result, PreparedNativeResult::Unit) {
                    Returned::Unit
                } else {
                    Returned::Scalar(bits)
                }
            }
            NativeInvoker::StringSlice(_)
                if no_reentry_failure
                    && matches!(
                        linked.result,
                        PreparedNativeResult::Ref {
                            encoding: PreparedRefResult::Direct(_),
                            vtable: None
                        }
                    ) =>
            {
                check_execution_cancel(cancel)?;
                let [r, s] = bases;
                // SAFETY: this installed adapter takes a live String and
                // two u64 offsets. The source loan ends before root release.
                let result = unsafe { heap.string(self.refs[r]) }
                    .map_err(Fault::from)
                    .and_then(|source| {
                        ShortLiteral::slice(source, self.scalars[s], self.scalars[s + 1])
                    });
                if matches!(result, Ok(None)) {
                    // The allocating adapter still owns every input.
                    return Ok(false);
                }
                clear_arguments(self.refs, body);
                check_execution_cancel(cancel)?;
                Returned::Ref(result?.expect("short slice").slot())
            }
            NativeInvoker::IntegerPair(contract) => {
                return self.try_integer_pair(contract, &linked.result, instruction, body, cancel);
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

    /// Only the VM's exact component home or an immediate can receive
    /// this result without first publishing the frame for allocation.
    fn try_integer_pair(
        &mut self,
        contract: IntegerMethodContract,
        result: &PreparedNativeResult,
        instruction: &PreparedInstruction,
        body: &PreparedFunc,
        cancel: &CancellationToken,
    ) -> Result<bool, Fault> {
        let PreparedNativeResult::Ref {
            encoding,
            vtable: None,
        } = result
        else {
            return Ok(false);
        };
        let Some(ResultSlot::Ref(slot)) = instruction.direct_result() else {
            return Err(Fault::InvalidEntry);
        };
        let slot = slot as usize;
        let home = body.values.as_ref().and_then(|map| map.home(slot));
        let immediate = match encoding {
            PreparedRefResult::Option(layout, _)
                if usize::BITS == 64 && layout.storage == EnumStorage::Scalar =>
            {
                Some(layout.some)
            }
            _ if home.is_none() => return Ok(false),
            _ => None,
        };
        check_execution_cancel(cancel)?;
        let words = numeric::pair(contract, &self.scalars[instruction.b() as usize..], result);
        clear_arguments(self.refs, body);
        check_execution_cancel(cancel)?;
        self.refs[slot] = if let Some(home) = home {
            // The exact signature fixes two root-free scalar words in field order.
            let start = home.start.scalars;
            self.scalars[start..start + 2].copy_from_slice(&words);
            GcSlot::NULL
        } else {
            let tag = words[0] as u16;
            GcSlot::inline_enum(tag, (immediate == Some(tag)).then_some(words[1]))
                .ok_or(Fault::InvalidAggregateLayout)?
        };
        Ok(true)
    }
}
