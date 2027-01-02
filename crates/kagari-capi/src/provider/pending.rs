//! A detached producer never borrows an actor, even while signalling readiness.
use std::{
    ffi::c_void,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use kagari::{DynamicCompletion, Value, advanced::HostError};

use super::{KAGARI_EFFECT_CONTEXT, KagariFnDesc, KagariModuleBuilder, Provider};
use crate::{
    abi::{
        Failure, KAGARI_OK, KagariCancel, KagariError, KagariSlice, KagariStatus, Result, errors,
        guard, read, required, run, slice, text,
    },
    runtime::KagariDropFn,
    value::{
        KAGARI_TYPE_STRING, KAGARI_VAL_BYTES, KAGARI_VAL_CHAR, KagariPayload, KagariVal, Roots,
        provider_type, type_code,
    },
};

pub type KagariCompleteOutcome = u32;
pub const KAGARI_COMPLETE_ACCEPTED: u32 = 0;
pub const KAGARI_COMPLETE_ALREADY_COMPLETED: u32 = 1;
pub const KAGARI_COMPLETE_RETIRED: u32 = 2;

/// Borrowed on startup. Each worker must retain its own reference before the
/// callback returns, and release it only after its last operation finishes.
pub struct KagariCompleter {
    endpoint: DynamicCompletion,
    expected: u32,
    state: AtomicU8,
}

#[test]
fn worker_references_are_thread_safe() {
    fn shared<T: Send + Sync>() {}

    shared::<KagariCompleter>();
}

const OPEN: u8 = 0;
const CLAIMED: u8 = 1;
const RETIRED: u8 = 2;

impl KagariCompleter {
    fn publish(
        &self,
        send: impl FnOnce(&DynamicCompletion) -> Result<bool>,
    ) -> Result<KagariCompleteOutcome> {
        // Never hold a lock across a foreign wake. The SDK arbitrates the winning
        // producer against last-wait retirement, which may race this claim.
        match self
            .state
            .compare_exchange(OPEN, CLAIMED, Ordering::AcqRel, Ordering::Acquire)
        {
            Err(RETIRED) => return Ok(KAGARI_COMPLETE_RETIRED),
            Err(_) => return Ok(KAGARI_COMPLETE_ALREADY_COMPLETED),
            Ok(_) => {}
        }
        match send(&self.endpoint) {
            Ok(true) => Ok(KAGARI_COMPLETE_ACCEPTED),
            Ok(false) => {
                self.state.store(RETIRED, Ordering::Release);
                Ok(KAGARI_COMPLETE_RETIRED)
            }
            Err(error) => {
                self.state.store(OPEN, Ordering::Release);
                Err(error)
            }
        }
    }

    fn resolve(&self, value: Value) -> Result<KagariCompleteOutcome> {
        if type_code(&value.ty()) != self.expected {
            return Err(Failure::invalid("wrong pending result type"));
        }
        self.publish(|endpoint| Ok(endpoint.complete(value)?))
    }

    fn reject(&self, message: String) -> Result<KagariCompleteOutcome> {
        self.publish(|endpoint| Ok(endpoint.fail(HostError::new(message))))
    }
}

/// The input snapshot and producer_cancel are borrowed until callback return.
/// Copy KAGARI_VAL_BYTES strings and clone the token before dispatching work.
/// Retain the completer before returning; final release without a reply cancels.
/// Never unwind or longjmp. A non-null error transfers an owned diagnostic.
pub type KagariAsyncHostFn = Option<
    unsafe extern "C" fn(
        *mut c_void,
        *const KagariVal,
        usize,
        *const KagariCancel,
        *mut KagariCompleter,
        *mut *mut KagariError,
    ) -> KagariStatus,
>;

fn detached(args: &[Value]) -> Result<Vec<KagariVal>> {
    let mut inputs = Vec::new();
    inputs
        .try_reserve_exact(args.len())
        .map_err(|_| Failure::invalid("too many producer arguments"))?;
    for value in args {
        inputs.push(match value {
            Value::String(text) => KagariVal {
                tag: KAGARI_VAL_BYTES,
                reserved: 0,
                r#as: KagariPayload {
                    bytes: KagariSlice::borrowed(text.as_bytes()),
                },
            },
            scalar if type_code(&scalar.ty()) <= KAGARI_VAL_CHAR => {
                Roots::new(0).encode(scalar.clone())?
            }
            _ => return Err(Failure::invalid("actor-local producer input")),
        });
    }
    Ok(inputs)
}

/// Register a cold async provider over scalars and Strings. The signature
/// describes the awaited result. Same userdata transfer as kagari_module_add_fn.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_module_add_pending_fn(
    module: *mut KagariModuleBuilder,
    desc: *const KagariFnDesc,
    callback: KagariAsyncHostFn,
    userdata: *mut c_void,
    drop_userdata: KagariDropFn,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let module = unsafe { module.as_mut() }.ok_or_else(|| Failure::invalid("null module"))?;
        let desc = unsafe { read(desc)? };
        let callback = callback.ok_or_else(|| Failure::invalid("null async callback"))?;
        if desc.effects != KAGARI_EFFECT_CONTEXT || desc.callback_count != 0 {
            return Err(Failure::invalid("invalid pending descriptor"));
        }
        let name = unsafe { text(desc.name)? };
        let sig = &desc.signature;
        let params = unsafe { slice(sig.params, sig.param_count)? }
            .iter()
            .copied()
            .map(provider_type)
            .collect::<Result<Vec<_>>>()?;
        let expected = sig.return_type;
        let result = provider_type(expected)?;
        let owner = Provider::new(userdata, drop_userdata);
        let provider = owner.clone();
        module
            .0
            .dynamic_pending_func(name, &params, result, move |args, cancel, endpoint| {
                let inputs = match detached(&args) {
                    Ok(inputs) => inputs,
                    Err(error) => {
                        endpoint.fail(HostError::new(error.into_message()));
                        return;
                    }
                };
                let cancel = KagariCancel(cancel);
                let mut error = ptr::null_mut();
                let borrowed = Arc::into_raw(Arc::new(KagariCompleter {
                    endpoint,
                    expected,
                    state: AtomicU8::new(OPEN),
                }));
                // SAFETY: the provider owns userdata. C borrows the initial strong
                // reference and the argument snapshot until this invocation returns.
                let status = unsafe {
                    callback(
                        provider.data,
                        inputs.as_ptr(),
                        inputs.len(),
                        &cancel,
                        borrowed.cast_mut(),
                        &mut error,
                    )
                };
                // SAFETY: only retained references can be released by the callback.
                let done = unsafe { Arc::from_raw(borrowed) };
                if !error.is_null() {
                    // SAFETY: the callback transfers an owned diagnostic.
                    let message = unsafe { Box::from_raw(error) }.into_message();
                    let _ = done.reject(message);
                } else if status != KAGARI_OK {
                    let _ = done.reject(format!("async provider status {status}"));
                }
            })?;
        owner.registered.store(true, Ordering::Relaxed);
        Ok(())
    })
}

/// The source reference must remain live throughout retain. Safe on any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_completer_retain(
    completer: *const KagariCompleter,
) -> *mut KagariCompleter {
    guard(|| {
        if !completer.is_null() {
            // SAFETY: the caller holds a live Arc reference for this operation.
            unsafe { Arc::increment_strong_count(completer) };
        }
        completer.cast_mut()
    })
}

/// Release one retained reference, never the callback's borrowed reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_completer_release(completer: *mut KagariCompleter) {
    guard(|| {
        if !completer.is_null() {
            // SAFETY: the caller transfers one retained strong reference.
            unsafe { Arc::decrement_strong_count(completer) };
        }
    });
}

unsafe fn finish(
    completer: *mut KagariCompleter,
    out: *mut KagariCompleteOutcome,
    error: *mut *mut KagariError,
    f: impl FnOnce(&KagariCompleter) -> Result<KagariCompleteOutcome>,
) -> KagariStatus {
    run(unsafe { errors(error) }, || {
        let out = unsafe { required(out)? };
        *out = f(unsafe { read(completer)? })?;
        Ok(())
    })
}

/// Only detached scalar values, including Unit. Invalid replies do not consume the endpoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_completer_resolve_val(
    completer: *mut KagariCompleter,
    val: KagariVal,
    out_outcome: *mut KagariCompleteOutcome,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    unsafe {
        finish(completer, out_outcome, out_err, |done| {
            if val.tag > KAGARI_VAL_CHAR {
                return Err(Failure::invalid("expected detached scalar"));
            }
            done.resolve(Roots::new(0).decode(&val)?)
        })
    }
}

/// Copy a UTF-8 String reply. No actor allocation occurs on this thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_completer_resolve_bytes(
    completer: *mut KagariCompleter,
    bytes: KagariSlice,
    out_outcome: *mut KagariCompleteOutcome,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    unsafe {
        finish(completer, out_outcome, out_err, |done| {
            if done.expected != KAGARI_TYPE_STRING {
                return Err(Failure::invalid("expected String producer"));
            }
            done.resolve(Value::String(text(bytes)?.to_owned()))
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_completer_reject(
    completer: *mut KagariCompleter,
    message: KagariSlice,
    out_outcome: *mut KagariCompleteOutcome,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    unsafe {
        finish(completer, out_outcome, out_err, |done| {
            done.reject(text(message)?.to_owned())
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_completer_cancel(
    completer: *mut KagariCompleter,
    out_outcome: *mut KagariCompleteOutcome,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    unsafe {
        finish(completer, out_outcome, out_err, |done| {
            done.publish(|endpoint| Ok(endpoint.cancel()))
        })
    }
}
