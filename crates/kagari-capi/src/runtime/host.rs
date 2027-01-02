//! Non-reentrant foreign objects. A descriptor selects an installed nominal
//! schema; neither a C value tag nor the shared pointer representation does.

use std::{
    ffi::c_void,
    ptr, result,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use kagari::{
    DynamicHostTypeId, DynamicRegisteredHost, NativeFault, ValType, Value,
    advanced::{DynamicHostField, DynamicHostMethod, HostError},
};

use super::{KagariDropFn, KagariRuntime, with_actor};
use crate::{
    abi::{
        Failure, KAGARI_ERR_BIND, KAGARI_ERR_UNSUPPORTED, KAGARI_OK, KagariCancel, KagariError,
        KagariSlice, KagariStatus, Result, errors, free, guard, owned, read, required, run, slice,
        text, token,
    },
    program::{KAGARI_CALL_SCOPED, KagariFunc, KagariSharedProgram, KagariSignatureDesc},
    provider::KagariModuleBuilder,
    value::{KAGARI_VAL_CHAR, KagariRoot, KagariVal, Lease, Roots, provider_type},
};

/// Bound to one program installation, including its compatible reloads.
pub struct KagariHostTypeId(DynamicHostTypeId<CHostObject>);

/// A revocation token, independent of all script proxies. Free it even after
/// removal. Freeing the token alone does not remove the object.
pub struct KagariRegisteredHost(DynamicRegisteredHost);

struct CHostObject {
    data: *mut c_void,
    release: KagariDropFn,
    registered: Option<Arc<AtomicBool>>,
}

// SAFETY: durable transfers require Send for the foreign object and destructor.
// Scoped wrappers have no destructor and are lent only on the calling thread.
unsafe impl Send for CHostObject {}

impl Drop for CHostObject {
    fn drop(&mut self) {
        if let Some(release) = self.release
            && self
                .registered
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            // SAFETY: only the successful registration owns this payload.
            unsafe { release(self.data) };
        }
    }
}

pub const KAGARI_HOST_SHARED: u32 = 0;
pub const KAGARI_HOST_UNIQUE: u32 = 1;

/// All object callbacks are synchronous and non-reentrant. Never unwind,
/// longjmp, save a receiver/argument pointer or access a shared receiver mutably.
/// Only scalar values travel through these callbacks (also Unit for methods).
pub type KagariHostGetFn =
    Option<unsafe extern "C" fn(*const c_void, *mut KagariVal) -> KagariStatus>;

/// Validate without mutating the receiver. Write owned preparation state to
/// out_prepared. Non-null state is passed to drop_prepared (if supplied)
/// on failure, cancellation or after commit.
pub type KagariHostPrepareFn =
    Option<unsafe extern "C" fn(*const c_void, KagariVal, *mut *mut c_void) -> KagariStatus>;

/// Infallibly publish a prepared change. The preparation state is borrowed.
pub type KagariHostCommitFn = Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>;

#[repr(C)]
pub struct KagariFieldDesc {
    pub name: KagariSlice,
    pub value_type: u32,
    pub get: KagariHostGetFn,
    /// For a readonly field leave prepare, commit and drop_prepared NULL.
    pub prepare: KagariHostPrepareFn,
    pub commit: KagariHostCommitFn,
    pub drop_prepared: KagariDropFn,
}

#[repr(C)]
pub struct KagariHostTypeDesc {
    pub name: KagariSlice,
    pub fields: *const KagariFieldDesc,
    pub field_count: usize,
}

/// The first argument is the borrowed payload, writable only for UNIQUE.
pub type KagariHostMethodFn = Option<
    unsafe extern "C" fn(*mut c_void, *const KagariVal, usize, *mut KagariVal) -> KagariStatus,
>;

#[repr(C)]
pub struct KagariHostMethodDesc {
    pub receiver: KagariSlice,
    pub name: KagariSlice,
    /// Excludes the leading receiver.
    pub signature: KagariSignatureDesc,
    pub access: u32,
    pub invoke: KagariHostMethodFn,
}

fn scalar(code: u32) -> Result<ValType> {
    let ty = provider_type(code)?;
    if code > KAGARI_VAL_CHAR {
        return Err(Failure::new(
            KAGARI_ERR_UNSUPPORTED,
            "Host callbacks require scalar carriers",
        ));
    }
    Ok(ty)
}

fn callback_result(
    status: KagariStatus,
    expected: u32,
    out: KagariVal,
) -> result::Result<Value, HostError> {
    if status != KAGARI_OK {
        return Err(HostError::new(format!("Host callback status {status}")));
    }
    if out.tag != expected {
        return Err(HostError::new("Host callback result type mismatch"));
    }
    // SAFETY: success initializes the exact scalar member. This empty table
    // cannot authorize a lease or access a VM during a receiver loan.
    unsafe { Roots::new(0).decode(&out) }.map_err(|e| HostError::new(e.into_message()))
}

struct Preparation {
    data: *mut c_void,
    release: KagariDropFn,
}

impl Drop for Preparation {
    fn drop(&mut self) {
        if let Some(release) = self.release
            && !self.data.is_null()
        {
            // SAFETY: the preparation transfers its state even on rejection.
            unsafe { release(self.data) };
        }
    }
}

unsafe fn field(desc: &KagariFieldDesc) -> Result<DynamicHostField<CHostObject>> {
    let get = desc
        .get
        .ok_or_else(|| Failure::invalid("missing Host getter"))?;
    let ty = scalar(desc.value_type)?;
    if ty == ValType::Unit {
        return Err(Failure::invalid("Unit Host field"));
    }
    let code = desc.value_type;
    let binding = DynamicHostField::new(
        unsafe { text(desc.name)? },
        ty,
        move |owner: &CHostObject| {
            let mut out = KagariVal::default();
            // SAFETY: shared receiver and distinct return storage live through get.
            let status = unsafe { get(owner.data, &mut out) };
            callback_result(status, code, out)
        },
    );
    match (desc.prepare, desc.commit, desc.drop_prepared) {
        (None, None, None) => Ok(binding),
        (Some(prepare), Some(commit), release) => Ok(binding.with_setter(move |owner, next| {
            let next = Roots::new(0)
                .encode(next)
                .map_err(|e| HostError::new(e.into_message()))?;
            let mut prepared = Preparation {
                data: ptr::null_mut(),
                release,
            };
            // SAFETY: the SDK lends only shared state until prepare returns.
            let status = unsafe { prepare(owner.data, next, &mut prepared.data) };
            if status != KAGARI_OK {
                return Err(HostError::new(format!("Host preparation status {status}")));
            }
            Ok(move |owner: &mut CHostObject| {
                // SAFETY: the SDK has revalidated and exclusively lent the receiver.
                unsafe { commit(owner.data, prepared.data) };
                drop(prepared);
            })
        })),
        _ => Err(Failure::invalid(
            "Host writes require both prepare and commit",
        )),
    }
}

/// Copy a nominal declaration and its adapters. Callbacks must remain valid
/// for the lifetime of all users of the installed provider, on any actor thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_module_add_host_type(
    module: *mut KagariModuleBuilder,
    desc: *const KagariHostTypeDesc,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        // SAFETY: the builder is exclusive, all descriptor bytes borrowed until return.
        let module = unsafe { module.as_mut() }.ok_or_else(|| Failure::invalid("null module"))?;
        let desc = unsafe { read(desc)? };
        let mut fields = Vec::new();
        let descriptors = unsafe { slice(desc.fields, desc.field_count)? };
        fields
            .try_reserve_exact(descriptors.len())
            .map_err(|_| Failure::invalid("too many fields"))?;
        for descriptor in descriptors {
            fields.push(unsafe { field(descriptor)? });
        }
        module
            .0
            .dynamic_host_type(unsafe { text(desc.name)? }, fields)?;
        Ok(())
    })
}

/// Register a checked shared or unique method. No NativeCtx or actor reentry
/// is available during payload access. Parameter and result tags are exact.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_module_add_host_method(
    module: *mut KagariModuleBuilder,
    desc: *const KagariHostMethodDesc,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let module = unsafe { module.as_mut() }.ok_or_else(|| Failure::invalid("null module"))?;
        let desc = unsafe { read(desc)? };
        let invoke = desc
            .invoke
            .ok_or_else(|| Failure::invalid("missing Host method"))?;
        let sig = &desc.signature;
        if sig.param_count > 16 {
            return Err(Failure::invalid(
                "Host methods accept at most 16 parameters",
            ));
        }
        let params = unsafe { slice(sig.params, sig.param_count)? }
            .iter()
            .copied()
            .map(scalar)
            .collect::<Result<Vec<_>>>()?;
        let result = scalar(sig.return_type)?;
        let expected = sig.return_type;
        let call = move |data: *mut c_void, args: &[Value]| {
            let mut inputs = [KagariVal::default(); 16];
            for (input, arg) in inputs.iter_mut().zip(args) {
                *input = Roots::new(0)
                    .encode(arg.clone())
                    .map_err(|e| NativeFault::dynamic_host(e.into_message()))?;
            }
            let mut out = KagariVal::default();
            // SAFETY: the checked receiver and argument window are live for this call only.
            let status = unsafe { invoke(data, inputs.as_ptr(), args.len(), &mut out) };
            callback_result(status, expected, out)
                .map_err(|e| NativeFault::dynamic_host(e.to_string()))
        };
        let method = match desc.access {
            KAGARI_HOST_SHARED => {
                DynamicHostMethod::Shared(Box::new(move |v: &CHostObject, args| call(v.data, args)))
            }
            KAGARI_HOST_UNIQUE => {
                DynamicHostMethod::Unique(Box::new(move |v: &mut CHostObject, args| {
                    call(v.data, args)
                }))
            }
            _ => return Err(Failure::invalid("unknown Host access mode")),
        };
        module.0.dynamic_host_method(
            unsafe { text(desc.receiver)? },
            unsafe { text(desc.name)? },
            &params,
            result,
            method,
        )?;
        Ok(())
    })
}

/// Resolve a fully qualified declaration such as game::Player in this program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_bind_host_type(
    program: *const KagariSharedProgram,
    path: KagariSlice,
    out_type: *mut *mut KagariHostTypeId,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_type)? };
        let program = unsafe { read(program)? };
        *out = owned(KagariHostTypeId(
            program.0.dynamic_host_type(unsafe { text(path)? })?,
        ));
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_host_type_id_free(id: *mut KagariHostTypeId) {
    guard(|| unsafe { free(id) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_registered_host_free(registration: *mut KagariRegisteredHost) {
    guard(|| unsafe { free(registration) });
}

/// On success transfer exclusive ownership until removal or shutdown. The
/// object must satisfy this exact declaration's callback contract. Both it and
/// its destructor must be safe to move to any thread owning the actor.
/// Use service handles for thread-affine objects. On failure retain ownership.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_register_host(
    rt: *mut KagariRuntime,
    id: *const KagariHostTypeId,
    payload: *mut c_void,
    drop_payload: KagariDropFn,
    out_registration: *mut *mut KagariRegisteredHost,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_registration)? };
        with_actor(rt, |actor| {
            let id = unsafe { read(id)? };
            if payload.is_null() {
                return Err(Failure::invalid("null Host payload"));
            }
            let accepted = Arc::new(AtomicBool::new(false));
            let object = CHostObject {
                data: payload,
                release: drop_payload,
                registered: Some(accepted.clone()),
            };
            let token = actor.vm.register_dynamic_host(&id.0, object)?;
            *out = owned(KagariRegisteredHost(token));
            accepted.store(true, Ordering::Relaxed);
            Ok(())
        })
    })
}

/// The new proxy travels as KAGARI_VAL_HOST_OBJ. Dropping it never revokes
/// the registration. Each proxy is independently owned by the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_root_host(
    rt: *mut KagariRuntime,
    registration: *const KagariRegisteredHost,
    out_root: *mut KagariRoot,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_root)? };
        with_actor(rt, |actor| {
            let registration = unsafe { read(registration)? };
            let root = actor.vm.root_dynamic_host(&registration.0)?;
            *out = actor.state().roots.insert(Lease::Host(Value::Host(root)))?;
            Ok(())
        })
    })
}

/// Immediately revoke existing proxies. The token remains caller-owned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_remove_host(
    rt: *mut KagariRuntime,
    registration: *const KagariRegisteredHost,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        with_actor(rt, |actor| {
            let registration = unsafe { read(registration)? };
            actor.vm.remove_dynamic_host(&registration.0)?;
            Ok(())
        })
    })
}

/// Exclusively lend a non-null payload for one synchronous KAGARI_CALL_SCOPED
/// activation. The bound signature includes the receiver; args excludes it.
/// The payload must satisfy the bound type's callback contract and must not
/// alias any registered payload. No destructor is run. The loan cannot escape.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_call_scoped(
    rt: *mut KagariRuntime,
    func: *const KagariFunc,
    id: *const KagariHostTypeId,
    payload: *mut c_void,
    args: *const KagariVal,
    argc: usize,
    cancel: *const KagariCancel,
    out_ret: *mut KagariVal,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_ret)? };
        with_actor(rt, |actor| {
            let (func, id, cancel) = unsafe { (read(func)?, read(id)?, token(cancel)) };
            if func.1 != KAGARI_CALL_SCOPED {
                return Err(Failure::new(KAGARI_ERR_BIND, "expected a scoped binding"));
            }
            if payload.is_null() || func.0.params().len().checked_sub(1) != Some(argc) {
                return Err(Failure::invalid(
                    "invalid scoped receiver or argument count",
                ));
            }
            let inputs = unsafe { slice(args, argc)? };
            let values = unsafe { actor.roots().arguments(inputs, &cancel)? };
            let mut loan = CHostObject {
                data: payload,
                release: None,
                registered: None,
            };
            let result = actor
                .vm
                .call_dynamic_scoped(&func.0, &id.0, &mut loan, &values, &cancel)?;
            *out = actor.state().roots.encode(result)?;
            Ok(())
        })
    })
}
