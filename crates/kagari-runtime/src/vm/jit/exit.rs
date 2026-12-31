//! Capture the generated frame before Rust can change FP. A tail branch
//! preserves the C return address, all arguments, alignment and Win64 home
//! space. These stubs never allocate a frame or borrow an AOT stack.
#[cfg(feature = "gc-stress")]
use super::preflight::stop;
use super::{Invocation, effect::native_effect, native_call};
use std::{arch::naked_asm, ffi::c_void, mem::offset_of};

const FP: usize = offset_of!(Invocation<'static, 'static>, exit_fp);
const PC: usize = offset_of!(Invocation<'static, 'static>, exit_pc);

macro_rules! suspend {
    ($target:ident) => {
        #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
        naked_asm!(
            "endbr64",
            "mov [rcx + {fp}], rbp",
            "mov rax, [rsp]",
            "mov [rcx + {pc}], rax",
            "jmp {target}",
            fp = const FP, pc = const PC, target = sym $target,
        );
        #[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
        naked_asm!(
            "endbr64",
            "mov [rdi + {fp}], rbp",
            "mov rax, [rsp]",
            "mov [rdi + {pc}], rax",
            "jmp {target}",
            fp = const FP, pc = const PC, target = sym $target,
        );
        #[cfg(target_arch = "aarch64")]
        naked_asm!(
            "hint #34", // bti c
            "str x29, [x0, #{fp}]",
            "str x30, [x0, #{pc}]",
            "b {target}",
            fp = const FP, pc = const PC, target = sym $target,
        );
    };
}

/// # Safety
/// The first argument is this invocation; the remaining arguments satisfy
/// the generated `JitCallFn` contract for its stopped operation.
#[unsafe(naked)]
pub(super) unsafe extern "C" fn call(_: *mut c_void, _: usize, _: *const u64, _: *mut u64) -> i32 {
    suspend!(native_call);
}

/// # Safety
/// The first argument is this invocation, stopped at the supplied effect.
#[unsafe(naked)]
pub(super) unsafe extern "C" fn effect(_: *mut c_void, _: usize) -> i32 {
    suspend!(native_effect);
}

/// # Safety
/// As for effect, with one additional allocation pressure or completion word.
#[cfg(feature = "gc-stress")]
#[unsafe(naked)]
pub(super) unsafe extern "C" fn stress_stop(_: *mut c_void, _: usize, _: usize) -> i32 {
    suspend!(stop);
}
