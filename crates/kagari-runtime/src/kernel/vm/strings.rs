use kagari_bytecode::compact::program::SlotBank;

use crate::kernel::heap::{GcError, GcSlot, storage::StringBuilder};

use super::{CallFrame, Execution, Fault};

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
        // The one bounded append has the formatter's pre-copy poll. Small
        // inputs also give the kernel a safepoint when collection is due.
        if len >= COPY_BYTES || self.heap.collection_due() {
            self.poll()?;
        }
        let mut builder = StringBuilder::new(len as u32)?;
        builder.push(self.string_input(source)?);
        let result = self.heap.finish_string(builder)?;
        self.scratch.refs[base + dst as usize] = result;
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

        self.poll()?;
        let mut builder = StringBuilder::new(len).map_err(|error| match error {
            GcError::LayoutOverflow => Fault::StringTooLong,
            error => Fault::Heap(error),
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

fn string_len(text: &str) -> Result<u32, Fault> {
    u32::try_from(text.len()).map_err(|_| Fault::StringTooLong)
}
