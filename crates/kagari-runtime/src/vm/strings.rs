mod aggregate;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::formatting::BuiltinFormat;
use kagari_exec::abi::representation::SlotBank;
use kagari_types::scalar::{BuiltinType, error::ScalarError};
use std::fmt::{self, Write};

use crate::heap::{GcError, GcHeap, GcSlot, storage::StringBuilder};

use super::{
    CallFrame, Execution, Fault, check_execution_cancel,
    text::{compare_utf8, write_debug_string, write_scalar},
};

const PART_BATCH: usize = 64;
const COPY_BYTES: usize = 4096;
const MAX_DISPLAY_BYTES: usize = 1024 * 1024;

impl Execution<'_> {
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
        let mut builder = self.format_builder(output.text.len())?;
        builder.push(&output.text);
        let result = self.heap.finish_string(builder)?;
        self.scratch.refs[base + dst as usize] = result;
        Ok(())
    }

    fn format_builder(&mut self, len: usize) -> Result<StringBuilder, Fault> {
        if len > MAX_DISPLAY_BYTES {
            return Err(Fault::StringFormatLimit);
        }
        StringBuilder::new_with_poll(len as u32, |upcoming_bytes| {
            // SAFETY: every input stays in the verified frame; formatting has
            // finished its heap loans and the output is still Rust-owned.
            // Even a zero budget must check whether collection is due.
            unsafe { self.poll_heap(upcoming_bytes) }
        })
    }

    pub(super) fn string_equal(&self, left: GcSlot, right: GcSlot) -> Result<bool, Fault> {
        let a = self.string_input(left)?;
        let b = self.string_input(right)?;
        if left == right {
            return Ok(true);
        }
        if a.len() != b.len() {
            return Ok(false);
        }
        if a.len() == 1 {
            return Ok(a.as_bytes()[0] == b.as_bytes()[0]);
        }
        compare_utf8(a, b, || {
            // Only check cancellation while borrowing immutable string bytes.
            self.check_cancel()
        })
        .map(|order| order.is_eq())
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

        let input = StringJoin {
            parts,
            separator,
            count,
            cancel: self.cancel,
        };
        let class = self.heap.page_string_class(len);
        let mut poll = |bytes| {
            // SAFETY: the verified inputs and complete banks remain live throughout the join.
            unsafe { self.poll_heap(bytes) }
        };
        if let Some(class) = class {
            poll(class.bytes)?;
            // SAFETY: the inputs remain rooted after admission. Filling only
            // borrows the heap and cannot collect the reserved output slot.
            return unsafe {
                self.heap.build_page_string(class, |heap, builder| {
                    input.fill(heap, |text| builder.push(text))
                })
            };
        }
        let mut builder = StringBuilder::new_with_poll(len, poll).map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })?;
        input.fill(self.heap, |text| builder.push(text))?;
        Ok(self.heap.finish_string(builder)?)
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

struct StringJoin<'a> {
    parts: GcSlot,
    separator: Option<GcSlot>,
    count: usize,
    cancel: &'a CancellationToken,
}

impl StringJoin<'_> {
    fn fill(&self, heap: &GcHeap, mut push: impl FnMut(&str)) -> Result<(), Fault> {
        for index in 0..self.count {
            if index != 0 {
                if index.is_multiple_of(PART_BATCH) {
                    check_execution_cancel(self.cancel)?;
                }
                if let Some(separator) = self.separator {
                    self.copy(heap, separator, &mut push)?;
                }
            }
            // SAFETY: the live root bank keeps the parts array and its edges.
            let part = unsafe { heap.array_ref(self.parts, index) }?;
            self.copy(heap, part, &mut push)?;
        }
        check_execution_cancel(self.cancel)
    }

    fn copy(
        &self,
        heap: &GcHeap,
        source: GcSlot,
        push: &mut impl FnMut(&str),
    ) -> Result<(), Fault> {
        // SAFETY: the source is a rooted separator or a traced array edge.
        // The shared heap loan spans the copy: cancellation cannot collect,
        // and pushing only initializes the separate, unpublished output.
        let input = unsafe { heap.string(source) }?;
        let mut offset = 0usize;
        while offset < input.len() {
            check_execution_cancel(self.cancel)?;
            let end = input.floor_char_boundary(offset.saturating_add(COPY_BYTES));
            push(&input[offset..end]);
            offset = end;
        }
        Ok(())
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
    use std::sync::Arc;

    use crate::{
        code::{
            StagedProgram,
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
        let image = StagedProgram::link(verify(empty_product("string-equality")), &cancel).unwrap();
        let mut vm = Vm::dedicated(image.image, RuntimeLimits::default());
        let literal = StringLiteralPool::default().intern("valid").unwrap();
        vm.with_execution([0, 0], &cancel, |execution| {
            let nul = StringLiteralPool::default().intern("\0").unwrap();
            for (text, equal) in [("\0", true), ("a", false), ("", false)] {
                let other = ShortLiteral::lookup(text).unwrap().slot();
                assert_eq!(execution.string_equal(nul.slot(), other).unwrap(), equal);
            }
            for left in [GcSlot::NULL, literal.slot()] {
                assert!(matches!(
                    execution.string_equal(left, GcSlot::NULL),
                    Err(Fault::Heap(GcError::InvalidSlot))
                ));
            }
        });
    }

    #[test]
    fn join_copy_keeps_sources_and_unpublished_output_outside_collection() {
        let cancel = CancellationToken::default();
        let mut heap = GcHeap::new();
        heap.set_min_gc_threshold(1);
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
        let image = StagedProgram::link(verify(empty_product("join_copy")), &cancel).unwrap();
        let mut scratch = Scratch::default();
        scratch.refs.push(parts);
        let input = super::StringJoin {
            parts,
            separator: Some(separator.slot()),
            count,
            cancel: &cancel,
        };
        let expected = vec![text.as_str(); count].join("|");
        let mut builder = StringBuilder::new(expected.len() as u32).unwrap();
        let before = heap.live_bytes();
        assert!(heap.collection_due_for(0));
        heap.fail_mark_growth = true;
        input.fill(&heap, |text| builder.push(text)).unwrap();
        assert!(heap.fail_mark_growth, "copying must not attempt collection");
        assert_eq!(heap.live_bytes(), before);
        assert!(matches!(
            // SAFETY: the bank holds the only managed input, parts.
            unsafe { scratch.poll_heap(&mut heap, &image.image.code, 0) },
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
        let image = StagedProgram::link(verify(empty_product("join_poll")), &cancel).unwrap();
        let mut vm = Vm::dedicated(image.image.clone(), RuntimeLimits::default());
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
        vm.heap.set_min_gc_threshold(64);
        assert!(!vm.heap.collection_due());
        vm.heap.fail_mark_growth = true;
        let mut execution = Execution {
            conversion_limits: Default::default(),
            native: None,
            observation: None,
            tasks: None,
            image: &image.image,
            scratch: &mut scratch,
            heap: &mut vm.heap,
            statics: &mut vm.statics,
            limits: vm.limits,
            cancel: &cancel,
            host: None,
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
