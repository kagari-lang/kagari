//! Verified scalar projection and host ABI for synchronous Compact JIT entries.
use std::{ffi::c_void, sync::Arc};

use crate::{
    abi::{native::NativeCodeOwner, representation::ValueType},
    operations::BinaryOp,
};

/// One projected, call-free body. Parameters occupy the prefix of the scalar bank.
#[derive(Debug, PartialEq, Eq)]
pub struct ScalarBody {
    pub slots: Vec<ValueType>,
    pub param_count: usize,
    pub instructions: Vec<ScalarInstruction>,
    pub return_pc: usize,
    pub result: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarInstruction {
    Poll {
        pc: usize,
    },
    Constant {
        dst: u32,
        bits: u64,
    },
    Copy {
        dst: u32,
        src: u32,
    },
    Binary {
        pc: usize,
        op: BinaryOp,
        dst: u32,
        lhs: u32,
        rhs: ScalarOperand,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarOperand {
    Slot(u32),
    Immediate(i32),
}

/// An actor-local, synchronous invocation context. Neither pointer may escape.
#[repr(C)]
pub struct JitVmCtx {
    pub runtime: *mut c_void,
    pub poll: unsafe extern "C" fn(*mut c_void, usize) -> i32,
}

/// Arguments and result use Compact scalar bits, not Rust values or GC slots.
/// Nonzero statuses must leave the result untouched. The entry may not unwind.
pub type JitEntryFn = unsafe extern "C" fn(*mut JitVmCtx, *const u64, *mut u64) -> i32;

#[derive(Debug)]
pub struct JitEntry {
    function: JitEntryFn,
    stack_bytes: usize,
}

impl JitEntry {
    /// # Safety
    /// The function must implement the JIT ABI for its exact projected body,
    /// report its word PCs, and use at most `stack_bytes` before calling a helper.
    pub unsafe fn new(function: JitEntryFn, stack_bytes: usize) -> Self {
        Self {
            function,
            stack_bytes,
        }
    }

    pub fn stack_bytes(&self) -> usize {
        self.stack_bytes
    }

    /// # Safety
    /// The caller must retain the image owner, admit the exact body and stack,
    /// supply its readable parameter prefix and a disjoint writable answer,
    /// and keep the invocation context valid until control returns.
    pub unsafe fn invoke(&self, ctx: *mut JitVmCtx, args: *const u64, out: *mut u64) -> i32 {
        // SAFETY: the caller supplies the admitted invocation for this entry.
        unsafe { (self.function)(ctx, args, out) }
    }
}

/// Entries are indexed by the exact Compact function index, not a live dispatch slot.
#[derive(Debug)]
pub struct JitImage {
    entries: Box<[Option<JitEntry>]>,
    _owner: Arc<dyn NativeCodeOwner>,
}

impl JitImage {
    /// # Safety
    /// The owner must retain the immutable machine code and dependencies of
    /// every entry; the table must correspond to the exact projected body order.
    pub unsafe fn new(entries: Vec<Option<JitEntry>>, owner: Arc<dyn NativeCodeOwner>) -> Self {
        Self {
            entries: entries.into_boxed_slice(),
            _owner: owner,
        }
    }

    pub fn body_count(&self) -> usize {
        self.entries.len()
    }

    pub fn entry(&self, index: usize) -> Option<&JitEntry> {
        self.entries.get(index)?.as_ref()
    }
}
