//! Addressing for ordinary and closure [super::JitLeafBinding] pages.
//! The first 96 root words always point directly to readable pages.
//! Larger page indices use the remaining 32 root words and three
//! successive seven-bit digits. A null branch or final page means
//! replay. Every populated page contains 64 initialized slots.

pub const PAGE_SIZE: usize = 64;
pub const RADIX_BITS: u32 = 7;
pub const WIDTH: usize = 1 << RADIX_BITS;
pub const TOP_SHIFT: u32 = 3 * RADIX_BITS;
pub const DIRECT_PAGES: usize = {
    let last_page = u32::MAX as usize / PAGE_SIZE;
    WIDTH - ((last_page >> TOP_SHIFT) + 1)
};
const _: () = assert!(PAGE_SIZE.is_power_of_two());

/// Select a child for a page outside the direct prefix. Start at
/// [TOP_SHIFT] and consume [RADIX_BITS] per level through shift zero.
pub fn branch(page: usize, shift: u32) -> usize {
    if shift == TOP_SHIFT {
        DIRECT_PAGES + (page >> shift)
    } else {
        (page >> shift) & (WIDTH - 1)
    }
}
