//! Fixed-frame AMD64 UNWIND_INFO produced by the pinned Windows target.
use super::Inspection;
use kagari_base::cancellation::CancellationToken;
use object::{
    LittleEndian as LE,
    pe::{IMAGE_DIRECTORY_ENTRY_EXCEPTION, ImageRuntimeFunctionEntry},
    pod::slice_from_all_bytes,
    read::pe::PeFile64,
};
use std::collections::BTreeMap;

pub(super) struct Frame {
    pub(super) end: u32,
    pub(super) size: u32,
}

pub(super) fn frames(
    image: &PeFile64<'_>,
    cancel: &CancellationToken,
) -> Inspection<BTreeMap<u32, Frame>> {
    let mut frames = BTreeMap::new();
    let Some(directory) = image.data_directory(IMAGE_DIRECTORY_ENTRY_EXCEPTION) else {
        return Ok(frames);
    };
    let sections = image.section_table();
    let data = directory.data(image.data(), &sections)?;
    let records = slice_from_all_bytes::<ImageRuntimeFunctionEntry>(data)
        .map_err(|_| "invalid AMD64 exception directory")?;
    let mut previous_end = 0;
    for record in records {
        cancel.check().map_err(|_| "cancelled")?;
        let start = record.begin_address.get(LE);
        let end = record.end_address.get(LE);
        if start < previous_end || start >= end {
            return Err("invalid or overlapping AMD64 function extents".into());
        }
        let addr = record.unwind_info_address_or_data.get(LE);
        let info = sections
            .pe_data_at(image.data(), addr)
            .ok_or("missing unwind record")?;
        let size = frame_size(info, end - start)?;
        frames.insert(start, Frame { end, size });
        previous_end = end;
    }
    Ok(frames)
}

fn frame_size(info: &[u8], extent: u32) -> Inspection<u32> {
    // Version 1, no handler, chain or frame register. The producer emits
    // fixed allocations only. Saves into the allocated frame don't grow it.
    let [1, prologue, count, 0, rest @ ..] = info else {
        return Err("unsupported AMD64 unwind header".into());
    };
    if u32::from(*prologue) > extent {
        return Err("prologue exceeds function extent".into());
    }
    let (slots, _) = rest.as_chunks::<2>();
    let mut codes = slots
        .get(..usize::from(*count))
        .ok_or("short unwind record")?
        .iter();
    let mut size = 0u32;
    while let Some(&[offset, operation]) = codes.next() {
        if offset > *prologue {
            return Err("unwind operation outside prologue".into());
        }
        let mut word = || -> Inspection<u32> {
            let bytes = codes.next().ok_or("short unwind operand")?;
            Ok(u32::from(u16::from_le_bytes(*bytes)))
        };
        let amount = match (operation & 15, u32::from(operation >> 4)) {
            (0, _) => 8,           // PUSH_NONVOL
            (1, 0) => word()? * 8, // ALLOC_LARGE, scaled
            (1, 1) => word()? | word()? << 16,
            (2, value) => 8 + value * 8, // ALLOC_SMALL
            (4 | 8, _) => {
                word()?;
                0
            }
            (5 | 9, _) => {
                word()?;
                word()?;
                0
            }
            _ => return Err("unsupported AMD64 unwind operation".into()),
        };
        size = size.checked_add(amount).ok_or("AMD64 frame overflow")?;
    }
    Ok(size)
}
