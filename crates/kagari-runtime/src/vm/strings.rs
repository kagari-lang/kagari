use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{program::SlotBank, word::formatting::BuiltinFormat};
use kagari_types::scalar::{BuiltinType, error::ScalarError};
use std::fmt::{self, Write};

use crate::heap::{GcError, GcSlot, storage::StringBuilder};

use super::{
    CallFrame, Execution, Fault, poll_heap,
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
        if len >= COPY_BYTES || self.heap.collection_due() {
            self.poll()?;
        }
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
        let rendered = if format.ty == BuiltinType::String {
            let source = self.scratch.refs[base + source as usize];
            let input = self.string_input(source)?;
            if input.len() > MAX_DISPLAY_BYTES {
                return Err(Fault::StringFormatLimit);
            }
            write_debug_string(&mut output, input)
        } else {
            let bits = self.scratch.scalars[frame.scalar_base as usize + source as usize];
            write_scalar(&mut output, format.ty, bits, format.debug)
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
            // A small result need not poll unless collection is due or the
            // allocation would exceed this actor's live-byte limit.
            if len >= COPY_BYTES
                || self.heap.collection_due()
                || self.heap.check_allocation(upcoming_bytes).is_err()
            {
                // SAFETY: every input stays in the verified frame; no text
                // borrowed from this heap crosses the collecting safepoint.
                unsafe { poll_heap(self.heap, &self.scratch.refs, self.cancel, upcoming_bytes) }?;
            }
            Ok::<(), Fault>(())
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
        compare_utf8(a, b, || {
            // Only check cancellation while borrowing immutable string bytes.
            self.cancel.check().map_err(|_| Fault::Cancelled)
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
        self.poll()?;
        // SAFETY: callers keep the parts and any separator in live verified
        // locals throughout both phases. No borrowed tail escapes across a poll.
        let count = unsafe { self.heap.refs(parts) }?.len();
        let mut len = match separator {
            Some(slot) => string_len(self.string_input(slot)?)?
                .checked_mul(count.saturating_sub(1) as u32)
                .ok_or(Fault::StringTooLong)?,
            None => 0,
        };
        for index in 0..count {
            if index != 0 && index.is_multiple_of(PART_BATCH) {
                self.poll()?;
            }
            let part = self.join_part(parts, index)?;
            len = len
                .checked_add(string_len(self.string_input(part)?)?)
                .ok_or(Fault::StringTooLong)?;
        }

        let mut builder = StringBuilder::new_with_poll(len, |upcoming_bytes| {
            // SAFETY: the verified locals still root the parts and separator;
            // the remaining live execution edges are in the same bank.
            unsafe { poll_heap(self.heap, &self.scratch.refs, self.cancel, upcoming_bytes) }
        })
        .map_err(|fault| match fault {
            Fault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong,
            fault => fault,
        })?;
        for index in 0..count {
            if index != 0 {
                if index.is_multiple_of(PART_BATCH) {
                    self.poll()?;
                }
                if let Some(separator) = separator {
                    self.copy_string(separator, &mut builder)?;
                }
            }
            let part = self.join_part(parts, index)?;
            self.copy_string(part, &mut builder)?;
        }
        self.poll()?;
        Ok(self.heap.finish_string(builder)?)
    }

    fn copy_string(&mut self, source: GcSlot, builder: &mut StringBuilder) -> Result<(), Fault> {
        let len = self.string_input(source)?.len();
        let mut offset = 0usize;
        while offset < len {
            // Poll before every nonempty chunk, including short fragments.
            // The source remains rooted by the separator local or parts array.
            self.poll()?;
            let input = self.string_input(source)?;
            let end = input.floor_char_boundary(offset.saturating_add(COPY_BYTES).min(len));
            builder.push(&input[offset..end]);
            offset = end;
        }
        Ok(())
    }

    fn join_part(&self, parts: GcSlot, index: usize) -> Result<GcSlot, Fault> {
        // SAFETY: the parts array stays rooted throughout this non-reentrant
        // operation, so no poll can invalidate it or its elements.
        Ok(unsafe { self.heap.refs(parts) }?[index])
    }

    fn string_input(&self, slot: GcSlot) -> Result<&str, Fault> {
        // SAFETY: private callers pass a rooted local or a traced part.
        // Literal allocations are leased by the current image lineage.
        Ok(unsafe { self.heap.string(slot) }?)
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
            self.cancel.check().map_err(|_| Fault::Cancelled)?;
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

    use crate::{
        code::{
            StagedProgram,
            tests::{empty_product, verify},
        },
        heap::{GcSlot, strings::StringLiteralPool},
        vm::{Execution, Fault, GcError, Limits, Scratch, Vm},
    };

    #[test]
    fn string_equality_validates_both_operands() {
        let cancel = CancellationToken::default();
        let image = StagedProgram::link(verify(empty_product("string-equality")), &cancel).unwrap();
        let mut vm = Vm::dedicated(image.image, Limits::default());
        let literal = StringLiteralPool::default().intern("valid").unwrap();
        vm.with_execution([0, 0], &cancel, |execution| {
            for left in [GcSlot::NULL, literal.slot()] {
                assert!(matches!(
                    execution.string_equal(left, GcSlot::NULL),
                    Err(Fault::Heap(GcError::InvalidSlot))
                ));
            }
        });
    }

    #[test]
    fn join_polls_with_output_size_before_allocating() {
        let cancel = CancellationToken::default();
        let image = StagedProgram::link(verify(empty_product("join_poll")), &cancel).unwrap();
        let mut vm = Vm::dedicated(image.image.clone(), Limits::default());
        let text = "魏".repeat(2049);
        let literal = StringLiteralPool::default().intern(&text).unwrap();
        // SAFETY: the literal is leased throughout, and the VM bank will root
        // the array at every safepoint.
        let parts = unsafe { vm.heap.alloc(0, &[literal.slot()], &[]) }.unwrap();
        let mut scratch = Scratch::default();
        scratch.refs.push(parts);
        vm.heap.set_min_gc_threshold(64);
        assert!(!vm.heap.collection_due());
        vm.heap.fail_mark_growth = true;
        let mut execution = Execution {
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
