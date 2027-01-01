mod aggregate;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::formatting::BuiltinFormat;
use kagari_exec::{abi::representation::SlotBank, heap::TEXT_BATCH_BYTES};
use kagari_types::scalar::{BuiltinType, error::ScalarError};
use std::fmt::{self, Write};

use crate::heap::{GcError, GcHeap, GcSlot, roots::Root, storage::StringOutput};

use super::{
    CallFrame, Execution, Fault, Vm, check_execution_cancel, poll_with,
    roots::PollRoots,
    text::{compare_utf8, write_debug_string, write_scalar},
};

const PART_BATCH: usize = 64;
const COPY_BYTES: usize = 4096;
const MAX_DISPLAY_BYTES: usize = 1024 * 1024;

impl Vm {
    pub(crate) fn root_string(
        &mut self,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Root, Fault> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        // SAFETY: exclusive entry has no running frames. Parked tasks
        // and static cells have registered roots.
        let slot = unsafe {
            StringInput::Snapshot(text).build(&mut self.heap, cancel, PollRoots::published(&[]))?
        };
        // SAFETY: the fresh string is live and registration cannot collect.
        Ok(unsafe { self.heap.root(slot) }?)
    }
}

impl Execution<'_> {
    /// Publish already prepared Native, record or formatter output.
    pub(super) fn copy_string(&mut self, text: &str) -> Result<GcSlot, Fault> {
        self.materialize_string(StringInput::Prepared(text))
    }

    /// Keep the Host and pending-result handoff's cancellation check
    /// before publishing the managed copy.
    pub(super) fn snapshot_string(&mut self, text: &str) -> Result<GcSlot, Fault> {
        self.materialize_string(StringInput::Snapshot(text))
    }

    fn materialize_string(&mut self, input: StringInput<'_>) -> Result<GcSlot, Fault> {
        let (roots, _) = self.scratch.roots_and_scalars(&self.image.code);
        // SAFETY: Rust text is independent of the heap. The only join
        // producer keeps the separator and parts in the verified banks.
        unsafe { input.build(self.heap, self.cancel, roots) }.map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })
    }

    pub(super) fn display_string(
        &mut self,
        frame: CallFrame,
        dst: u32,
        source: u32,
    ) -> Result<(), Fault> {
        let base = frame.ref_base as usize;
        let source = self.scratch.refs[base + source as usize];
        let len = self.string_input(source)?.len();
        if len > MAX_DISPLAY_BYTES {
            return Err(Fault::StringFormatLimit);
        }
        self.check_cancel()?;
        self.scratch.refs[base + dst as usize] = source;
        Ok(())
    }

    pub(super) fn format_builtin(
        &mut self,
        frame: CallFrame,
        dst: u32,
        source: u32,
        format: BuiltinFormat,
    ) -> Result<(), Fault> {
        let base = frame.ref_base as usize;
        let mut output = FormatBuffer {
            cancel: self.cancel,
            text: String::new(),
            since_poll: 0,
            failed: None,
        };
        let rendered = match format {
            BuiltinFormat::Builtin {
                ty: BuiltinType::String,
                ..
            } => {
                let input = self.string_input(self.scratch.refs[base + source as usize])?;
                if input.len() > MAX_DISPLAY_BYTES {
                    return Err(Fault::StringFormatLimit);
                }
                write_debug_string(&mut output, input)
            }
            BuiltinFormat::Builtin { ty, debug } => {
                let bits = self.scratch.scalars[frame.scalar_base as usize + source as usize];
                write_scalar(&mut output, ty, bits, debug)
            }
            BuiltinFormat::StructuralDebug => {
                self.write_aggregate(&mut output, frame, source)?;
                Ok(())
            }
        };
        if let Some(failure) = output.failed {
            return Err(failure);
        }
        rendered.map_err(|_| Fault::Numeric(ScalarError::InvalidOperandDomain))?;
        // FormatBuffer checked the display limit on every append.
        self.scratch.refs[base + dst as usize] = self.copy_string(&output.text)?;
        Ok(())
    }

    pub(super) fn concat_strings(
        &mut self,
        frame: CallFrame,
        dst: u32,
        base: u32,
        array: u32,
        count: u32,
    ) -> Result<(), Fault> {
        // The ordinary constructor roots the array before consuming staging.
        // This temporary remains a verified initialized local, even on success.
        self.make_array(frame, array, base, count, SlotBank::Ref)?;
        let local = frame.ref_base as usize;
        let parts = self.scratch.refs[local + array as usize];
        let result = self.join_parts(parts, None)?;
        self.scratch.refs[local + dst as usize] = result;
        Ok(())
    }

    pub(super) fn join_strings(
        &mut self,
        frame: CallFrame,
        dst: u32,
        parts: u32,
        separator: u32,
    ) -> Result<(), Fault> {
        let base = frame.ref_base as usize;
        let parts = self.scratch.refs[base + parts as usize];
        let separator = self.scratch.refs[base + separator as usize];
        let result = self.join_parts(parts, Some(separator))?;
        self.scratch.refs[base + dst as usize] = result;
        Ok(())
    }

    fn join_parts(&mut self, parts: GcSlot, separator: Option<GcSlot>) -> Result<GcSlot, Fault> {
        self.check_cancel()?;
        // SAFETY: callers keep the parts and any separator in live verified
        // locals throughout both phases. No borrowed tail escapes across a poll.
        let count = unsafe { self.heap.array_len(parts) }?;
        let mut len = match separator {
            Some(slot) => string_len(self.string_input(slot)?)?
                .checked_mul(count.saturating_sub(1) as u32)
                .ok_or(Fault::StringTooLong)?,
            None => 0,
        };
        for index in 0..count {
            if index != 0 && index.is_multiple_of(PART_BATCH) {
                self.check_cancel()?;
            }
            let part = self.join_part(parts, index)?;
            len = len
                .checked_add(string_len(self.string_input(part)?)?)
                .ok_or(Fault::StringTooLong)?;
        }

        self.materialize_string(StringInput::Join {
            parts,
            separator,
            count,
            len,
        })
    }

    fn join_part(&self, parts: GcSlot, index: usize) -> Result<GcSlot, Fault> {
        // SAFETY: the parts array stays rooted throughout this non-reentrant
        // operation, so no poll can invalidate it or its elements.
        Ok(unsafe { self.heap.array_ref(parts, index) }?)
    }

    fn string_input(&self, slot: GcSlot) -> Result<&str, Fault> {
        // SAFETY: private callers pass a rooted local or a traced part.
        // Literal allocations are leased by the current image lineage.
        Ok(unsafe { self.heap.string(slot) }?)
    }
}

#[inline]
pub(super) fn string_equal(
    heap: &GcHeap,
    cancel: &CancellationToken,
    left: GcSlot,
    right: GcSlot,
) -> Result<bool, Fault> {
    // SAFETY: both operands are rooted by the verified register bank or
    // leased literals. Neither validation nor cancellation can collect.
    let (a, b) = unsafe { (heap.string(left)?, heap.string(right)?) };
    if left == right {
        return Ok(true);
    }
    if a.len() != b.len() {
        return Ok(false);
    }
    if a.len() == 1 {
        return Ok(a.as_bytes()[0] == b.as_bytes()[0]);
    }
    if a.len() <= TEXT_BATCH_BYTES {
        return Ok(a == b);
    }
    equal_long(cancel, a, b)
}

#[inline(never)]
fn equal_long(cancel: &CancellationToken, a: &str, b: &str) -> Result<bool, Fault> {
    compare_utf8(a, b, || check_execution_cancel(cancel)).map(|order| order.is_eq())
}

enum StringInput<'a> {
    Prepared(&'a str),
    Snapshot(&'a str),
    Join {
        parts: GcSlot,
        separator: Option<GcSlot>,
        count: usize,
        len: u32,
    },
}

impl StringInput<'_> {
    // SAFETY: the provider covers every live edge, including the complete
    // backing graph of a join. Filling cannot collect or reenter.
    unsafe fn build(
        self,
        heap: &mut GcHeap,
        cancel: &CancellationToken,
        roots: PollRoots<'_>,
    ) -> Result<GcSlot, Fault> {
        let len = match self {
            Self::Prepared(text) | Self::Snapshot(text) => string_len(text)?,
            Self::Join { len, .. } => len,
        };
        heap.build_string(
            len,
            |heap, bytes| unsafe { poll_with(heap, bytes, roots) },
            |heap, out| unsafe { self.fill(heap, cancel, out) },
        )
    }

    // SAFETY: every join input is live in this heap and the writer only
    // appends to separate unpublished storage.
    unsafe fn fill(
        self,
        heap: &GcHeap,
        cancel: &CancellationToken,
        mut out: StringOutput<'_>,
    ) -> Result<(), Fault> {
        let mut copy = |mut text: &str| -> Result<(), Fault> {
            while !text.is_empty() {
                check_execution_cancel(cancel)?;
                let (chunk, rest) = text.split_at(text.floor_char_boundary(COPY_BYTES));
                out.push(chunk);
                text = rest;
            }
            Ok(())
        };
        match self {
            Self::Prepared(text) => {
                out.push(text);
                return Ok(());
            }
            Self::Snapshot(text) => copy(text)?,
            Self::Join {
                parts,
                separator,
                count,
                ..
            } => {
                // SAFETY: the source bank roots the entire join. Neither
                // a cancellation check nor an unpublished push can collect.
                for index in 0..count {
                    if index != 0 {
                        if index.is_multiple_of(PART_BATCH) {
                            check_execution_cancel(cancel)?;
                        }
                        if let Some(separator) = separator {
                            copy(unsafe { heap.string(separator) }?)?;
                        }
                    }
                    let part = unsafe { heap.array_ref(parts, index) }?;
                    copy(unsafe { heap.string(part) }?)?;
                }
            }
        }
        check_execution_cancel(cancel)
    }
}

struct FormatBuffer<'a> {
    cancel: &'a CancellationToken,
    text: String,
    since_poll: usize,
    failed: Option<Fault>,
}

impl Write for FormatBuffer<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        match self.append(text) {
            Ok(()) => Ok(()),
            Err(fault) => {
                self.failed = Some(fault);
                Err(fmt::Error)
            }
        }
    }
}

impl FormatBuffer<'_> {
    fn append(&mut self, text: &str) -> Result<(), Fault> {
        if text.len() > MAX_DISPLAY_BYTES - self.text.len() {
            return Err(Fault::StringFormatLimit);
        }
        self.since_poll += text.len();
        if self.since_poll >= COPY_BYTES {
            check_execution_cancel(self.cancel)?;
            self.since_poll = 0;
        }
        self.text
            .try_reserve(text.len())
            .map_err(|_| GcError::AllocationFailure)?;
        self.text.push_str(text);
        Ok(())
    }
}

fn string_len(text: &str) -> Result<u32, Fault> {
    u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;
    use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
    use std::sync::Arc;

    use super::string_equal;

    use crate::{
        code::{
            Published,
            tests::{empty_product, verify},
        },
        heap::{
            GcHeap, GcSlot,
            arrays::ArrayInit,
            storage::{ShortLiteral, StringBuilder},
            strings::StringLiteralPool,
        },
        vm::{Execution, Fault, GcError, RuntimeLimits, Scratch, Vm},
    };

    #[test]
    fn string_equality_validates_both_operands() {
        let cancel = CancellationToken::default();
        let image = Published::link(verify(empty_product("string-equality")), &cancel).unwrap();
        let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
        let literal = StringLiteralPool::default().intern("valid").unwrap();
        vm.with_execution([0, 0], &cancel, |execution| {
            let nul = StringLiteralPool::default().intern("\0").unwrap();
            for (text, equal) in [("\0", true), ("a", false), ("", false)] {
                let other = ShortLiteral::lookup(text).unwrap().slot();
                assert_eq!(
                    string_equal(execution.heap, &cancel, nul.slot(), other).unwrap(),
                    equal
                );
            }
            for left in [GcSlot::NULL, literal.slot()] {
                assert!(matches!(
                    string_equal(execution.heap, &cancel, left, GcSlot::NULL),
                    Err(Fault::Heap(GcError::InvalidSlot))
                ));
            }
        });
    }

    #[test]
    fn only_equal_prefixes_beyond_the_first_batch_poll() {
        let cancel = CancellationToken::default();
        cancel.cancel();
        let pool = StringLiteralPool::default();
        let mut heap = GcHeap::new();
        for n in [0, 1, 4095, 4096, 4097] {
            let text = "x".repeat(n);
            let literal = pool.intern(&text).unwrap();
            let mut builder = StringBuilder::new(n as u32).unwrap();
            builder.push(&text);
            let other = heap.finish_string(builder).unwrap();
            let left = literal.slot();
            assert_ne!(left, other);
            assert!(string_equal(&heap, &cancel, left, left).unwrap());
            let result = string_equal(&heap, &cancel, left, other);
            if n > 4096 && EXECUTION_CANCELLATION {
                assert!(matches!(result, Err(Fault::Cancelled)));
            } else {
                assert!(result.unwrap());
            }
        }
        let a = pool.intern(&"a".repeat(4097)).unwrap();
        for index in [4095, 4096] {
            let mut text = "a".repeat(4097);
            text.replace_range(index..=index, "b");
            let b = pool.intern(&text).unwrap();
            let result = string_equal(&heap, &cancel, a.slot(), b.slot());
            if index == 4096 && EXECUTION_CANCELLATION {
                assert!(matches!(result, Err(Fault::Cancelled)));
            } else {
                assert!(!result.unwrap());
            }
        }
    }

    #[test]
    fn join_copy_keeps_sources_and_unpublished_output_outside_collection() {
        let cancel = CancellationToken::default();
        let mut heap = GcHeap::new();
        heap.set_young_budget(1);
        let text = "魏".repeat(super::COPY_BYTES / 3 + 1);
        let count = super::PART_BATCH + 1;
        let literal = StringLiteralPool::default().intern(&text).unwrap();
        let separator = StringLiteralPool::default().intern("|").unwrap();
        let literals = Arc::from([literal.clone(), separator.clone()]);
        heap.lease_literals(&literals).unwrap();
        // SAFETY: all parts are protected by the retained literal lease.
        let parts = unsafe {
            heap.init_array(
                ArrayInit::RepeatRef(literal.slot(), count as u32),
                |_, _| Ok::<_, GcError>(()),
            )
        }
        .unwrap();
        let image = Published::link(verify(empty_product("join_copy")), &cancel).unwrap();
        let mut scratch = Scratch::default();
        scratch.refs.push(parts);
        let expected = vec![text.as_str(); count].join("|");
        let input = super::StringInput::Join {
            parts,
            separator: Some(separator.slot()),
            count,
            len: expected.len() as u32,
        };
        let mut builder = StringBuilder::new(expected.len() as u32).unwrap();
        let before = heap.live_bytes();
        assert!(heap.collection_due_for(0));
        heap.fail_mark_growth = true;
        // SAFETY: parts is in the live bank, the separator is leased
        // and the private builder cannot collect.
        unsafe { input.fill(&heap, &cancel, builder.output()) }.unwrap();
        assert!(heap.fail_mark_growth, "copying must not attempt collection");
        assert_eq!(heap.live_bytes(), before);
        assert!(matches!(
            // SAFETY: the bank holds the only managed input, parts.
            unsafe { scratch.poll_heap(&mut heap, &image.revision.code, 0) },
            Err(Fault::Heap(GcError::AllocationFailure))
        ));
        assert!(!heap.fail_mark_growth);
        // The failed collection never observed the builder's unpublished storage.
        let output = heap.finish_string(builder).unwrap();
        // SAFETY: the finished output is fresh and no allocation poll intervenes.
        assert_eq!(unsafe { heap.string(output) }.unwrap(), expected);
    }

    #[test]
    fn join_polls_with_output_size_before_allocating() {
        let cancel = CancellationToken::default();
        let image = Published::link(verify(empty_product("join_poll")), &cancel).unwrap();
        let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
        let text = "魏".repeat(2049);
        let literal = StringLiteralPool::default().intern(&text).unwrap();
        vm.heap
            .lease_literals(&Arc::from([literal.clone()]))
            .unwrap();
        // SAFETY: the literal is leased throughout, and the VM bank will root
        // the array at every safepoint.
        let parts = unsafe {
            vm.heap
                .init_array(ArrayInit::Refs(&[literal.slot()]), |_, _| {
                    Ok::<_, GcError>(())
                })
        }
        .unwrap();
        let mut scratch = Scratch::default();
        scratch.refs.push(parts);
        vm.heap.set_young_budget(64);
        assert!(!vm.heap.collection_due());
        vm.heap.fail_mark_growth = true;
        let mut execution = Execution {
            actor_data: &mut Default::default(),
            conversion_limits: Default::default(),
            native: None,
            observation: None,
            tasks: None,
            image: &image.revision,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &cancel,
            host: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            before_instruction: None,
        };
        assert!(matches!(
            execution.join_parts(parts, None),
            Err(Fault::Heap(GcError::AllocationFailure))
        ));
        assert!(!execution.heap.fail_mark_growth);
        let output = execution.join_parts(parts, None).unwrap();
        // SAFETY: no safepoint runs between completion and this read.
        assert_eq!(unsafe { execution.heap.string(output) }.unwrap(), text);
    }
}
