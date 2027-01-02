//! The host initializes non-collecting leaves. An offline object
//! carries field offsets and never retains a process address.
use super::{JitCallFn, JitCapacity, JitEffectFn, JitVmCtx, text};
use crate::{abi::native_call::LeafHelper, protocol_exec::hashing::ScalarHash};
use std::{
    ffi::{c_int, c_void},
    mem::offset_of,
    ptr,
    sync::atomic::AtomicBool,
};

static QUIET: AtomicBool = AtomicBool::new(false);

impl Default for JitCapacity {
    fn default() -> Self {
        Self::INACTIVE
    }
}

impl JitVmCtx {
    /// Native backends resolve symbolic leaves when emitting a context load.
    pub const fn leaf_offset(helper: LeafHelper) -> usize {
        match helper {
            LeafHelper::HashScalar => offset_of!(Self, hash_scalar),
            LeafHelper::RemF32 => offset_of!(Self, rem_f32),
            LeafHelper::RemF64 => offset_of!(Self, rem_f64),
        }
    }

    pub fn new(
        runtime: *mut c_void,
        poll: unsafe extern "C" fn(*mut c_void, usize) -> i32,
        call: JitCallFn,
        effect: JitEffectFn,
        remember: unsafe extern "C" fn(*mut c_void, *mut u8),
    ) -> Self {
        Self {
            runtime,
            cancel_flag: &QUIET,
            poll,
            call,
            effect,
            remember,
            hash_scalar: ScalarHash::compute,
            rem_f32,
            rem_f64,
            return_pc: usize::MAX,
            trap_origin: 0,
            bindings: ptr::null(),
            closures: ptr::null(),
            closure_count: 0,
            closure_image: 0,
            method_rows: ptr::null(),
            method_slot: None,
            capacity: JitCapacity::default(),
            stack_limit: usize::MAX,
            binding_stack_bound: usize::MAX,
            no_host_handles: 0,
            trap_tail_elided: 0,
            struct_epoch: u16::MAX,
            constant_owner: u64::MAX,
            reserve: None,
            stress_probe: None,
            stress_stop: None,
            new_buffer: None,
            unit_leaf: None,
            short_text: ptr::null(),
            copy_slice: None,
            repeat_ref: None,
            repeat_scalar: None,
            repeat_slots: ptr::null(),
            direct_entries: 0,
            entry_fp: 0,
            stop_pc: 0,
            stop_epoch: 0,
            frame_roots: ptr::null_mut(),
            frame_scalars: ptr::null_mut(),
            frame_output: 0,
            guard_floor: 0,
            guard_len: 0,
            release_guards: None,
            constants: ptr::null(),
            compare_bytes: memcmp,
            move_bytes: memmove,
            decode_char: text::decode_char,
            count_chars: text::count_chars,
        }
    }
}

// Keep the system leaf in the host context. Offline objects cannot
// carry an external relocation for a generated libc call.
unsafe extern "C" {
    fn memmove(dst: *mut c_void, src: *const c_void, len: usize) -> *mut c_void;

    fn memcmp(left: *const c_void, right: *const c_void, len: usize) -> c_int;
}

// CLIF has no floating-point remainder instruction. These leaf helpers use
// Rust's same primitive remainder as the checked scalar evaluator.
extern "C" fn rem_f32(lhs: f32, rhs: f32) -> f32 {
    lhs % rhs
}

extern "C" fn rem_f64(lhs: f64, rhs: f64) -> f64 {
    lhs % rhs
}
