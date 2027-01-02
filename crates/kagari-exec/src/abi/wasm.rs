//! Memory32 ABI of a single synchronous entry. The Runtime owns the
//! activation and refreshes both bank addresses after every transfer.
#[repr(C)]
#[derive(Default)]
pub struct Context {
    pub depth: u32,
    pub limit: u32,
    pub cancel: u32,
    pub return_pc: u32,
    pub origin: u64,
    pub roots: u32,
    pub scalars: u32,
    pub reply: u64,
}

pub const DEPTH_EXHAUSTED: i32 = 8;
pub const EFFECT: u32 = 0;
pub const CALL: u32 = 1;
pub const REMEMBER: u32 = 2;
pub const RESTART: u32 = 3;
pub const SIGNAL: u32 = 4;
