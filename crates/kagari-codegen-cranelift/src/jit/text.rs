//! Pack executable text within an image. The system provider still owns
//! every mapping, permission transition and instruction-cache flush.
use cranelift_jit::{BranchProtection, JITMemoryKind, JITMemoryProvider, SystemMemoryProvider};
use cranelift_module::ModuleResult;
use std::{
    io::{self, Error},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

// Grow small images gradually. A large definition gets its own mapping
// without evicting the remaining space for small definitions.
const MAX_CHUNK: usize = 64 * 1024;

pub(super) struct TextMemory {
    system: SystemMemoryProvider,
    cursor: *mut u8,
    remaining: usize,
    next: usize,
    preferred: usize,
    // JITModule owns the provider and requests storage synchronously
    // without passing a function ID. Only the serial linker sets this
    // offset, for the duration of one definition. Zero means no hint.
    header: Arc<AtomicU32>,
}

// SAFETY: the cursor borrows only the exclusively owned system allocation.
// Moving the provider moves its owner and never moves the mapped bytes.
unsafe impl Send for TextMemory {}

impl TextMemory {
    pub(super) fn new(preferred: u32, header: Arc<AtomicU32>) -> Self {
        Self {
            system: SystemMemoryProvider::new(),
            cursor: ptr::null_mut(),
            remaining: 0,
            next: 4096,
            preferred: preferred as usize,
            header,
        }
    }

    fn retire(&mut self) {
        self.cursor = ptr::null_mut();
        self.remaining = 0;
    }

    fn take(&mut self, size: usize, align: usize, header: usize) -> Option<*mut u8> {
        // The function must still meet its required alignment. Put the
        // aligned unit containing the header at the preferred boundary.
        let slack = self.remaining.checked_sub(size)?;
        let mut padding = self.cursor.align_offset(align);
        if header != 0 && self.preferred > align {
            let unit = header & !(align - 1);
            let preferred = self.cursor.wrapping_add(unit).align_offset(self.preferred);
            if preferred <= slack {
                padding = preferred;
            }
        }
        self.remaining = slack.checked_sub(padding)?;
        let start = self.cursor.wrapping_add(padding);
        self.cursor = start.wrapping_add(size);
        Some(start)
    }
}

impl JITMemoryProvider for TextMemory {
    fn allocate(&mut self, size: usize, align: u64, kind: JITMemoryKind) -> io::Result<*mut u8> {
        if !matches!(kind, JITMemoryKind::Executable) || size == 0 || size > MAX_CHUNK {
            return self.system.allocate(size, align, kind);
        }
        let alignment = usize::try_from(align)
            .ok()
            .filter(|a| a.is_power_of_two())
            .ok_or_else(|| Error::other("invalid code alignment"))?;
        let header = self.header.load(Ordering::Relaxed) as usize;
        if let Some(start) = self.take(size, alignment, header) {
            return Ok(start);
        }
        let chunk = self.next.max(size.next_power_of_two());
        let start = match self
            .system
            .allocate(chunk, align, JITMemoryKind::Executable)
        {
            Ok(start) => start,
            Err(_) if chunk > size => return self.system.allocate(size, align, kind),
            Err(error) => return Err(error),
        };
        self.next = (chunk * 2).min(MAX_CHUNK);
        self.cursor = start;
        self.remaining = chunk;
        self.take(size, alignment, header)
            .ok_or_else(|| Error::other("unaligned executable mapping"))
    }

    fn finalize(&mut self, protection: BranchProtection) -> ModuleResult<()> {
        self.retire();
        self.system.finalize(protection)
    }

    unsafe fn free_memory(&mut self) {
        self.retire();
        // SAFETY: CodeMemory releases this module after its last user.
        unsafe { self.system.free_memory() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;

    #[test]
    fn text_respects_alignment_and_starts_fresh_after_publication() {
        let header = Arc::new(AtomicU32::new(13));
        let mut memory = TextMemory::new(32, header.clone());
        let mut live = Vec::<Range<usize>>::new();
        for batch in [
            // A block beginning at offset 24 with size 72 ends at 96.
            // Only mandatory alignment fits in the remaining 4000 bytes.
            &[(72, 8), (4000, 8)][..],
            &[(3, 1), (41, 64), (MAX_CHUNK + 1, 16), (127, 32), (4096, 16)][..],
            &[(8, 8), (7, 32)][..],
        ] {
            for &(size, align) in batch {
                let start = memory
                    .allocate(size, align, JITMemoryKind::Executable)
                    .unwrap();
                let range = start.addr()..start.addr() + size;
                assert_eq!(range.start % align as usize, 0);
                if size == 72 {
                    // Offset 13 should be five bytes past the preferred
                    // boundary while keeping the function aligned to eight.
                    assert_eq!((range.start + 13) % 32, 5);
                } else if size == 4000 {
                    assert_eq!(range.start, live[0].end);
                }
                for old in &live {
                    assert!(range.end <= old.start || range.start >= old.end);
                }
                // SAFETY: allocation returns a fresh writable extent until
                // finalize. Reusing a sealed tail here would fault.
                unsafe { start.write_bytes(0, size) };
                live.push(range);
            }
            header.store(0, Ordering::Relaxed);
            memory.finalize(BranchProtection::None).unwrap();
        }
        // SAFETY: no code was invoked and no pointer escapes this test.
        unsafe { memory.free_memory() };
    }
}
