//! Foreign providers use the same checked callback invoker as SDK registrations.
mod pending;

use crate::{
    abi::{
        Failure, KAGARI_ERR_INVALID_STATE, KAGARI_ERR_RUNTIME_FAULT, KAGARI_OK, KagariBytes,
        KagariError, KagariSlice, KagariStatus, Result, errors, free, guard, owned, read, required,
        run, slice, text,
    },
    program::KagariSignatureDesc,
    runtime::{ActorState, KagariDropFn, next_id},
    value::{KAGARI_VAL_CALLBACK, KagariRoot, KagariVal, Lease, Roots, provider_type},
};
use kagari::{ModuleBuilder, NativeCtx, NativeFault, NativeModule, ValType, Value};
use std::{
    cell::Cell,
    ffi::c_void,
    ptr, result,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct KagariModuleBuilder(pub(crate) ModuleBuilder);

pub struct KagariNativeCtx {
    _opaque: (),
}

/// Full context effects. A foreign provider cannot opt out of the runtime checks.
pub const KAGARI_EFFECT_CONTEXT: u32 = 0;

#[repr(C)]
pub struct KagariFnDesc {
    pub name: KagariSlice,
    pub signature: KagariSignatureDesc,
    pub effects: u32,
    /// Exact signatures in CALLBACK parameter order; no nested callbacks.
    pub callbacks: *const KagariSignatureDesc,
    pub callback_count: usize,
}

/// Arguments, temporary roots and ctx are borrowed only during this callback on
/// this thread. Initialize the tagged result on success. A non-null error must
/// transfer an owned KagariError. Never unwind or longjmp across the callback.
pub type KagariHostFn = Option<
    unsafe extern "C" fn(
        *mut c_void,
        *mut KagariNativeCtx,
        *const KagariVal,
        usize,
        *mut KagariVal,
        *mut *mut KagariError,
    ) -> KagariStatus,
>;

struct Provider {
    data: *mut c_void,
    release: KagariDropFn,
    registered: AtomicBool,
}

// SAFETY: successful registration requires thread-safe data, concurrent invocation
// on independent actors, and destruction on the final owner's thread.
unsafe impl Send for Provider {}

unsafe impl Sync for Provider {}

impl Provider {
    fn new(data: *mut c_void, release: KagariDropFn) -> Arc<Self> {
        Arc::new(Self {
            data,
            release,
            registered: AtomicBool::new(false),
        })
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        if *self.registered.get_mut()
            && let Some(release) = self.release
        {
            // SAFETY: the final provider lease owns this destruction.
            unsafe { release(self.data) };
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_module_builder_new(path: KagariSlice) -> *mut KagariModuleBuilder {
    guard(|| {
        unsafe { text(path) }
            .map(|p| owned(KagariModuleBuilder(NativeModule::builder(p))))
            .unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_module_builder_free(module: *mut KagariModuleBuilder) {
    guard(|| unsafe { free(module) });
}

/// On success the provider owns userdata until its last user drops. The host
/// guarantees concurrent use and destruction on any thread. Descriptors are copied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_module_add_fn(
    module: *mut KagariModuleBuilder,
    desc: *const KagariFnDesc,
    callback: KagariHostFn,
    userdata: *mut c_void,
    drop_userdata: KagariDropFn,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        // SAFETY: the module is exclusively lent; descriptor storage remains live.
        let module = unsafe { module.as_mut() }.ok_or_else(|| Failure::invalid("null module"))?;
        let desc = unsafe { read(desc)? };
        let callback = callback.ok_or_else(|| Failure::invalid("null callback"))?;
        if desc.effects != KAGARI_EFFECT_CONTEXT {
            return Err(Failure::invalid("unknown effect policy"));
        }
        let name = unsafe { text(desc.name)? };
        let sig = &desc.signature;
        let mut callbacks = unsafe { slice(desc.callbacks, desc.callback_count)? }.iter();
        let params = unsafe { slice(sig.params, sig.param_count)? }
            .iter()
            .map(|&code| {
                if code != KAGARI_VAL_CALLBACK {
                    return provider_type(code);
                }
                let cb = callbacks
                    .next()
                    .ok_or_else(|| Failure::invalid("missing callback signature"))?;
                let args = unsafe { slice(cb.params, cb.param_count)? }
                    .iter()
                    .copied()
                    .map(provider_type)
                    .collect::<Result<Vec<_>>>()?;
                ValType::callback(&args, &provider_type(cb.return_type)?)
                    .ok_or_else(|| Failure::invalid("invalid callback signature"))
            })
            .collect::<Result<Vec<_>>>()?;
        if callbacks.next().is_some() {
            return Err(Failure::invalid("extra callback signature"));
        }
        let result = provider_type(sig.return_type)?;
        let owner = Provider::new(userdata, drop_userdata);
        let provider = owner.clone();
        module
            .0
            .dynamic_func(name, &params, result, move |cx, args| {
                invoke(cx, args, |ctx, args, out, error| {
                    // SAFETY: provider owns the callback and data; the frame pins arguments and outputs.
                    unsafe { callback(provider.data, ctx, args.as_ptr(), args.len(), out, error) }
                })
            })?;
        owner.registered.store(true, Ordering::Relaxed);
        Ok(())
    })
}

struct Frame<'a, 'call, 'vm> {
    cx: &'a mut NativeCtx<'call, 'vm>,
    roots: Roots,
    error: Option<String>,
}

type Active = Option<(usize, *mut c_void)>;
thread_local! {
    static ACTIVE: Cell<Active> = const { Cell::new(None) };
}

struct Restore(Active);

impl Drop for Restore {
    fn drop(&mut self) {
        ACTIVE.set(self.0);
    }
}

fn with_context<T>(
    ctx: *mut KagariNativeCtx,
    f: impl FnOnce(&mut Frame<'_, '_, '_>) -> Result<T>,
) -> Result<T> {
    let Some((_, frame)) = ACTIVE.get().filter(|(id, _)| *id == ctx.addr()) else {
        return Err(Failure::new(
            KAGARI_ERR_INVALID_STATE,
            "expired or busy callback context",
        ));
    };
    let _restore = Restore(ACTIVE.take());
    // SAFETY: only invoke installs a frame. The matching ID on this thread proves
    // it is still in scope. Removing it excludes nested access until f returns.
    f(unsafe { &mut *frame.cast::<Frame<'_, '_, '_>>() })
}

fn host_error(error: Failure) -> NativeFault {
    NativeFault::dynamic_host(error.into_message())
}

fn invoke(
    cx: &mut NativeCtx<'_, '_>,
    args: &[Value],
    call: impl FnOnce(
        *mut KagariNativeCtx,
        &[KagariVal],
        &mut KagariVal,
        &mut *mut KagariError,
    ) -> KagariStatus,
) -> result::Result<Value, NativeFault> {
    let id = next_id().ok_or(NativeFault::Failed("callback IDs exhausted"))?;
    let mut frame = Frame {
        cx,
        roots: Roots::new(id as u64),
        error: None,
    };
    let args = args
        .iter()
        .cloned()
        .map(|v| frame.roots.encode(v))
        .collect::<Result<Vec<_>>>()
        .map_err(host_error)?;
    let mut out = KagariVal::default();
    let mut error = ptr::null_mut();
    let status = {
        let _restore = Restore(ACTIVE.replace(Some((id, ptr::from_mut(&mut frame).cast()))));
        call(ptr::without_provenance_mut(id), &args, &mut out, &mut error)
    };
    if !error.is_null() {
        // SAFETY: the callback transfers its owned diagnostic, never a borrowed pointer.
        return Err(host_error(*unsafe { Box::from_raw(error) }));
    }
    if let Some(message) = frame.error {
        return Err(NativeFault::dynamic_host(message));
    }
    if status != KAGARI_OK {
        return Err(NativeFault::dynamic_host(format!(
            "foreign callback status {status}"
        )));
    }
    // SAFETY: the callback initializes the tagged member; the containing record was zeroed.
    unsafe { frame.roots.decode(&out) }.map_err(host_error)
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_ctx_actor_data(ctx: *mut KagariNativeCtx) -> *mut c_void {
    guard(|| {
        with_context(ctx, |frame| {
            Ok(frame
                .cx
                .actor_data::<ActorState>()
                .map_err(native_error)?
                .foreign
                .data)
        })
        .unwrap_or_default()
    })
}

/// Promote a temporary, parkable callback or string lease to the owning actor.
/// The result is released with kagari_root_drop after the outer call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_ctx_root_retain(
    ctx: *mut KagariNativeCtx,
    root: KagariRoot,
    out_root: *mut KagariRoot,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_root)? };
        with_context(ctx, |frame| {
            let lease = frame.roots.get(root)?.clone();
            let state = frame
                .cx
                .actor_data_mut::<ActorState>()
                .map_err(native_error)?;
            *out = state.roots.insert(lease)?;
            Ok(())
        })
    })
}

/// Reenter synchronously using callback-local handles. Results are temporary.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_ctx_call_callback(
    ctx: *mut KagariNativeCtx,
    callback: KagariRoot,
    args: *const KagariVal,
    argc: usize,
    out_ret: *mut KagariVal,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_ret)? };
        with_context(ctx, |frame| {
            let Lease::Callback(value) = frame.roots.get(callback)? else {
                return Err(Failure::invalid("expected callback root"));
            };
            let args = unsafe { frame.roots.arguments(slice(args, argc)?, frame.cx.cancel()) }
                .inspect_err(|_| {
                    // Cancellation observed while decoding must also terminate the outer call.
                    let _ = frame.cx.dynamic_check_cancel();
                })?;
            let result = frame
                .cx
                .call_dynamic_callback(value, &args)
                .map_err(native_error)?;
            *out = frame.roots.encode(result)?;
            Ok(())
        })
    })
}

fn native_error(error: NativeFault) -> Failure {
    Failure::new(KAGARI_ERR_RUNTIME_FAULT, error.to_string())
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_ctx_is_cancelled(ctx: *mut KagariNativeCtx) -> bool {
    guard(|| {
        with_context(ctx, |frame| {
            let cancelled = frame.cx.cancel().check().is_err();
            if cancelled {
                let _ = frame.cx.dynamic_check_cancel();
            }
            Ok(cancelled)
        })
        .unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_ctx_set_error(
    ctx: *mut KagariNativeCtx,
    message: KagariSlice,
) -> KagariStatus {
    run(None, || {
        with_context(ctx, |frame| {
            frame.error = Some(unsafe { text(message)? }.to_owned());
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_ctx_string_new(
    ctx: *mut KagariNativeCtx,
    string: KagariSlice,
    out_root: *mut KagariRoot,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_root)? };
        with_context(ctx, |frame| {
            let lease = frame
                .cx
                .dynamic_string_new(unsafe { text(string)? })
                .map_err(native_error)?;
            *out = frame.roots.insert(Lease::String(lease))?;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_ctx_string_copy(
    ctx: *mut KagariNativeCtx,
    root: KagariRoot,
    out_bytes: *mut *mut KagariBytes,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_bytes)? };
        with_context(ctx, |frame| {
            let Lease::String(root) = frame.roots.get(root)? else {
                return Err(Failure::invalid("expected string root"));
            };
            let value = frame.cx.dynamic_string(root).map_err(native_error)?;
            *out = owned(KagariBytes(value.as_bytes().to_vec()));
            Ok(())
        })
    })
}
