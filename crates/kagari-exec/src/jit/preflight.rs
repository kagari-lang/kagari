//! Private allocation continuations. The generated branch carries permission
//! from the probe or rooted poll to one claim and at most one completion.
use std::ffi::c_void;

use crate::heap::ArrayKind;

pub const ENABLED: bool = cfg!(feature = "gc-stress");

/// A probe returns an actual pressure estimate for a rooted poll or one of
/// these disjoint results. Layout sizes cannot exceed isize::MAX.
pub const READY: usize = usize::MAX;
pub const UNSPLIT: usize = usize::MAX - 1;

/// A tail carries the two verified u16 counts in the low and high halves.
/// All arrays carry the original u64 length, before narrowing.
#[repr(u16)]
#[derive(Clone, Copy)]
pub enum Shape {
    Tail,
    Array,
    Buffer,
    /// Number of bytes between two checked UTF-8 boundaries.
    StringSlice,
}

pub type Probe = unsafe extern "C" fn(*mut c_void, Shape, ArrayKind, u64) -> usize;

/// READY on this immediate miss edge requests completion without a second
/// poll. All other arguments are estimates for a pre-instruction stop.
pub type Stop = unsafe extern "C" fn(*mut c_void, usize, usize) -> i32;
