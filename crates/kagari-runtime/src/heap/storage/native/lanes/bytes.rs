//! Non-collecting bulk UTF-8 operations on a single packed U8 lane.

use std::{ptr, slice, str};

use crate::{
    heap::{
        GcError, GcHeap, GcSlot,
        storage::{Block, StringBuilder, StringWriter},
    },
    native::payload::NativeData,
};

use super::{Lane, LaneError, LaneGuard, LaneKind, LanePayload, check_access};

const COPY_CHUNK: usize = 4096;

pub(crate) struct ByteLane<'guard> {
    pub(crate) owner: GcSlot,
    pub(crate) tag: u16,
    pub(crate) guard: Option<&'guard LaneGuard>,
}

pub(crate) enum ByteSource<'text> {
    Text(&'text str),
    String(GcSlot),
}

impl Lane {
    fn byte_prefix(&self) -> &[u8] {
        assert_eq!(self.kind, LaneKind::U8);
        if self.len == 0 {
            return &[];
        }
        let block = self.block.as_ref().expect("nonempty U8 lane has storage");
        // SAFETY: this is a checked U8 lane and only its initialized prefix is lent.
        unsafe { slice::from_raw_parts(block.base(), self.len) }
    }

    fn byte_growth(&self, extra: usize) -> Result<(usize, usize), GcError> {
        let needed = self.len.checked_add(extra).ok_or(GcError::LayoutOverflow)?;
        u8_string_bytes(needed)?;
        let max_capacity = (u32::MAX as usize).min(isize::MAX as usize);
        let capacity = if needed > self.capacity {
            needed.max(self.capacity.saturating_mul(2).min(max_capacity))
        } else {
            self.capacity
        };
        Ok((needed, capacity))
    }
}

impl<T: NativeData> LanePayload<T> {
    fn byte_lane(&self) -> Result<&Lane, LaneError> {
        match self.lanes.entries() {
            [lane] if lane.is_prefix() && lane.kind == LaneKind::U8 => Ok(lane),
            _ => Err(LaneError::InvalidValue),
        }
    }
}

/// Exact flat String allocation size, including its header and padding.
pub(crate) fn u8_string_bytes(len: usize) -> Result<usize, GcError> {
    let len = u32::try_from(len).map_err(|_| GcError::LayoutOverflow)?;
    Ok(StringWriter::layout(len)?.size())
}

impl GcHeap {
    /// Additional capacity to admit at the growth peak, while the old block is live.
    ///
    /// # Safety
    /// The owner must meet the requirements of `read_lane_native`.
    pub(crate) unsafe fn u8_append_bytes<T: NativeData>(
        &self,
        location: &ByteLane<'_>,
        extra: usize,
    ) -> Result<usize, LaneError> {
        // SAFETY: the caller establishes ownership and liveness.
        let payload = unsafe {
            self.checked_native_slot::<LanePayload<T>>(location.owner, location.tag, true)?
                .as_ref()
        };
        check_access(&payload.guard, location.guard, true)?;
        let lane = payload.byte_lane()?;
        let (_, capacity) = lane.byte_growth(extra)?;
        Ok(if capacity != lane.capacity {
            capacity
        } else {
            0
        })
    }

    /// Recheck admission after the caller's safepoint. Commit growth and tail
    /// together; an interrupted copy cannot change the initialized prefix.
    ///
    /// # Safety
    /// The owner must meet the requirements of `read_lane_native`. A String
    /// source must be live in this heap or a leased immutable literal. A Rust
    /// text source must not borrow the Native payload or its backing storage;
    /// growth can free the old lane block. `check` must not reenter this heap
    /// or invalidate these loans.
    pub(crate) unsafe fn append_u8<T: NativeData>(
        &mut self,
        location: &ByteLane<'_>,
        source: ByteSource<'_>,
        mut check: impl FnMut() -> Result<(), LaneError>,
    ) -> Result<(), LaneError> {
        check()?;
        // SAFETY: the owner and any source slot are live; there is no safepoint.
        let payload = unsafe {
            self.checked_native_slot::<LanePayload<T>>(location.owner, location.tag, true)?
        }
        .as_ptr();
        unsafe { check_access(&(*payload).guard, location.guard, true)? };
        let bytes = match source {
            ByteSource::Text(text) => text,
            ByteSource::String(slot) => unsafe { self.string(slot)? },
        }
        .as_bytes();
        // SAFETY: the checked edit is exclusive. A String loan cannot alias the
        // Native owner or its separately allocated lane block.
        let [lane] = (unsafe { (*payload).lanes.entries_mut() }) else {
            return Err(LaneError::InvalidValue);
        };
        if !lane.is_prefix() || lane.kind != LaneKind::U8 {
            return Err(LaneError::InvalidValue);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let (needed, capacity) = lane.byte_growth(bytes.len())?;
        let revision = unsafe { (*payload).revision }
            .checked_add(1)
            .ok_or(LaneError::RevisionOverflow)?;
        let staged = if capacity != lane.capacity {
            let peak = self.admit_bytes(capacity)?;
            let next = Block::new(LaneKind::U8.layout(capacity)?)?;
            // SAFETY: the entire initialized prefix fits in this fresh block.
            unsafe { copy_bytes(&next, 0, lane.byte_prefix(), &mut check)? };
            Some((next, peak - lane.bytes()))
        } else {
            None
        };
        let block = staged
            .as_ref()
            .map(|(next, _)| next)
            .or(lane.block.as_ref())
            .expect("nonempty append fits in a block");
        // SAFETY: the tail fits, is exclusively accessible, and cannot alias bytes.
        unsafe { copy_bytes(block, lane.len, bytes, &mut check)? };
        check()?;
        if let Some((next, live_bytes)) = staged {
            self.live_bytes = live_bytes;
            lane.block = Some(next);
            lane.capacity = capacity;
        }
        lane.len = needed;
        // SAFETY: same exclusive payload access; the lane borrow is disjoint.
        unsafe { (*payload).revision = revision };
        Ok(())
    }

    /// Materialize a flat String while the entire builder capacity is still
    /// charged. Root the result before the next safepoint.
    ///
    /// # Safety
    /// The owner must meet the requirements of `read_lane_native`. `check`
    /// must not reenter the heap or invalidate the lane loan.
    pub(crate) unsafe fn snapshot_u8<T: NativeData>(
        &mut self,
        location: &ByteLane<'_>,
        mut check: impl FnMut() -> Result<(), LaneError>,
    ) -> Result<GcSlot, LaneError> {
        check()?;
        // SAFETY: the caller establishes ownership and liveness. The build
        // never collects or reenters, and publishes only after the loan ends.
        let payload = unsafe {
            self.checked_native_slot::<LanePayload<T>>(location.owner, location.tag, true)?
                .as_ref()
        };
        check_access(&payload.guard, location.guard, false)?;
        let lane = payload.byte_lane()?;
        let len = u32::try_from(lane.len).map_err(|_| GcError::LayoutOverflow)?;
        let mut builder = StringBuilder::new_with_poll(len, |bytes| self.check_allocation(bytes))?;
        let mut rest = lane.byte_prefix();
        while !rest.is_empty() {
            check()?;
            let chunk = &rest[..rest.len().min(COPY_CHUNK)];
            let text = match str::from_utf8(chunk) {
                Ok(text) => text,
                Err(error) if error.error_len().is_none() && chunk.len() < rest.len() => {
                    // SAFETY: the UTF-8 validator identified the valid prefix.
                    // Retry the incomplete character at the start of the next chunk.
                    unsafe { str::from_utf8_unchecked(&chunk[..error.valid_up_to()]) }
                }
                Err(_) => return Err(LaneError::InvalidValue),
            };
            builder.push(text);
            rest = &rest[text.len()..];
        }
        check()?;
        Ok(self.finish_string(builder)?)
    }
}

/// # Safety
/// The destination range must fit in the block, be exclusively writable and
/// not overlap `bytes`. The check must not invalidate the ranges.
unsafe fn copy_bytes(
    block: &Block,
    offset: usize,
    bytes: &[u8],
    check: &mut impl FnMut() -> Result<(), LaneError>,
) -> Result<(), LaneError> {
    assert!(bytes.len() <= block.size() - offset);
    for (index, chunk) in bytes.chunks(COPY_CHUNK).enumerate() {
        check()?;
        let offset = offset + index * COPY_CHUNK;
        // SAFETY: the callers grant exclusive access to this block's tail (or
        // a fresh block) and the source cannot alias it. The range fits without
        // forming a reference to any uninitialized bytes.
        unsafe { ptr::copy_nonoverlapping(chunk.as_ptr(), block.base().add(offset), chunk.len()) };
    }
    Ok(())
}

#[cfg(test)]
mod tests;
