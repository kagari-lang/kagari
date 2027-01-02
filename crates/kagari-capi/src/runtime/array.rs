//! One synchronous numeric loan under exclusive actor admission.

use std::{ffi::c_void, ptr};

use kagari::{ArrayElement, Runtime, Value};

use super::{KagariRuntime, with_actor};
use crate::{
    abi::{
        Failure, KAGARI_ERR_HOST_CALLBACK, KAGARI_OK, KagariError, KagariStatus, Result, errors,
        run,
    },
    value::{
        KAGARI_VAL_F32, KAGARI_VAL_F64, KAGARI_VAL_I8, KAGARI_VAL_I16, KAGARI_VAL_I32,
        KAGARI_VAL_I64, KAGARI_VAL_U8, KAGARI_VAL_U16, KAGARI_VAL_U32, KAGARI_VAL_U64, KagariRoot,
        KagariValTag, Lease,
    },
};

/// Arguments: userdata, read-only data, writable data, element count.
/// Only the selected pointer is non-NULL; never dereference it at count zero.
/// Do not retain either pointer, unwind or longjmp through the callback.
pub type KagariArrayVisitor =
    Option<unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, usize) -> KagariStatus>;

/// Visit a fixed numeric array once. Kind must be its exact numeric KAGARI_VAL_* tag.
/// The runtime remains busy even for empty arrays. A non-OK visitor status becomes
/// KAGARI_ERR_HOST_CALLBACK; writes already made remain visible.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_array_with_slice(
    rt: *mut KagariRuntime,
    root: KagariRoot,
    kind: KagariValTag,
    writable: bool,
    visitor: KagariArrayVisitor,
    userdata: *mut c_void,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        with_actor(rt, |actor| {
            let Lease::Array(array) = actor.roots().get(root)?.clone() else {
                return Err(Failure::invalid("expected array root"));
            };
            let visitor = visitor.ok_or_else(|| Failure::invalid("null array visitor"))?;
            let visit = |read, write, len| {
                // SAFETY: the visitor is synchronous and the caller guarantees it
                // uses only the selected slice, within its extent and lifetime.
                unsafe { visitor(userdata, read, write, len) }
            };
            let value = &array;
            let vm = &mut actor.vm;
            let status = match kind {
                KAGARI_VAL_I8 => loan::<i8>(vm, value, writable, visit),
                KAGARI_VAL_I16 => loan::<i16>(vm, value, writable, visit),
                KAGARI_VAL_I32 => loan::<i32>(vm, value, writable, visit),
                KAGARI_VAL_I64 => loan::<i64>(vm, value, writable, visit),
                KAGARI_VAL_U8 => loan::<u8>(vm, value, writable, visit),
                KAGARI_VAL_U16 => loan::<u16>(vm, value, writable, visit),
                KAGARI_VAL_U32 => loan::<u32>(vm, value, writable, visit),
                KAGARI_VAL_U64 => loan::<u64>(vm, value, writable, visit),
                KAGARI_VAL_F32 => loan::<f32>(vm, value, writable, visit),
                KAGARI_VAL_F64 => loan::<f64>(vm, value, writable, visit),
                _ => return Err(Failure::invalid("expected numeric array element kind")),
            }?;
            if status != KAGARI_OK {
                return Err(Failure::new(
                    KAGARI_ERR_HOST_CALLBACK,
                    format!("array visitor status {status}"),
                ));
            }
            Ok(())
        })
    })
}

fn loan<T: ArrayElement>(
    vm: &mut Runtime,
    value: &Value,
    writable: bool,
    visit: impl FnOnce(*const c_void, *mut c_void, usize) -> KagariStatus,
) -> Result<KagariStatus> {
    if writable {
        let data = vm.borrow_dynamic_array_mut::<T>(value)?;
        Ok(visit(ptr::null(), data.as_mut_ptr().cast(), data.len()))
    } else {
        let data = vm.borrow_dynamic_array::<T>(value)?;
        Ok(visit(data.as_ptr().cast(), ptr::null_mut(), data.len()))
    }
}
