//! Runtime pointers are opaque, never-reused keys, not addresses. A stale C
//! token therefore needs no dereference, even after the actor has been freed.

mod array;
mod host;
mod tasks;

use crate::{
    abi::{
        Failure, KAGARI_ERR_BIND, KAGARI_ERR_INVALID_STATE, KAGARI_ERR_PANIC,
        KAGARI_ERR_UNSUPPORTED, KagariBytes, KagariCancel, KagariError, KagariSlice, KagariStatus,
        Result, errors, guard, owned, read, required, run, slice, text, token,
    },
    engine::KagariRuntimeLimits,
    program::{KAGARI_CALL_SYNC, KagariFunc, KagariSharedProgram},
    value::{KagariRoot, KagariVal, Lease, Roots},
};
use kagari::{
    DynamicTask, Error, Runtime, Value,
    advanced::{CancellationToken, ReflectionAccessError},
};
use std::{
    collections::HashMap,
    ffi::c_void,
    ptr,
    sync::{
        Arc, LazyLock, Mutex, RwLock, TryLockError,
        atomic::{AtomicUsize, Ordering},
    },
};

pub struct KagariRuntime {
    _opaque: (),
}

pub type KagariDropFn = Option<unsafe extern "C" fn(*mut c_void)>;

pub(crate) struct ForeignActorData {
    pub(crate) data: *mut c_void,
    release: KagariDropFn,
}

// SAFETY: the host transfers exclusive ownership and promises that destruction
// is legal on the actor's current thread, including after a sequential move.
unsafe impl Send for ForeignActorData {}

impl Drop for ForeignActorData {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            // SAFETY: only this owning container invokes the host destructor.
            unsafe { release(self.data) };
        }
    }
}

pub(crate) struct ActorState {
    pub(crate) roots: Roots,
    pub(crate) foreign: ForeignActorData,
}

struct Actor {
    tasks: HashMap<usize, DynamicTask>,
    vm: Runtime,
}

impl Actor {
    fn roots(&self) -> &Roots {
        &self
            .vm
            .actor_data::<ActorState>()
            .expect("installed actor state")
            .roots
    }

    fn state(&mut self) -> &mut ActorState {
        self.vm
            .actor_data_mut::<ActorState>()
            .expect("installed actor state")
    }
}

type Actors = HashMap<usize, Arc<Mutex<Actor>>>;
static ACTORS: LazyLock<RwLock<Actors>> = LazyLock::new(RwLock::default);
static NEXT: AtomicUsize = AtomicUsize::new(1);

// Runtime and temporary callback tables must never accept one another's roots.
pub(crate) fn next_id() -> Option<usize> {
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
        .ok()
}

fn with_actor<T>(rt: *mut KagariRuntime, f: impl FnOnce(&mut Actor) -> Result<T>) -> Result<T> {
    // Retain under the directory lock, then release it BEFORE execution or drops.
    // try_lock supplies exclusive admission before any mutable reference exists.
    let actor = ACTORS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&rt.addr())
        .cloned()
        .ok_or_else(|| Failure::new(KAGARI_ERR_INVALID_STATE, "expired runtime"))?;
    let mut actor = actor.try_lock().map_err(|err| match err {
        TryLockError::WouldBlock => {
            Failure::new(KAGARI_ERR_INVALID_STATE, "runtime already active")
        }
        TryLockError::Poisoned(_) => Failure::new(KAGARI_ERR_PANIC, "runtime poisoned"),
    })?;
    // Unwinding through this guard poisons the actor before run catches the panic.
    f(&mut actor)
}

/// Returns NULL on failure. On success, data and its optional destructor transfer
/// to the actor; destruction must be legal on any thread that owns the actor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_program_create_runtime(
    program: *const KagariSharedProgram,
    optional_limits: *const KagariRuntimeLimits,
    fixed_revision: bool,
    optional_actor_data: *mut c_void,
    drop_actor_data: KagariDropFn,
) -> *mut KagariRuntime {
    guard(|| {
        // SAFETY: borrowed program and optional limits are live during construction.
        let (Some(program), limits) = (unsafe { program.as_ref() }, unsafe {
            optional_limits.as_ref()
        }) else {
            return ptr::null_mut();
        };
        let Some(id) = next_id() else {
            return ptr::null_mut();
        };
        let data = ActorState {
            roots: Roots::new(id as u64),
            foreign: ForeignActorData {
                data: optional_actor_data,
                release: None,
            },
        };
        let vm = match (fixed_revision, limits) {
            (false, None) => program.0.actor_with_data(data),
            (true, None) => program.0.fixed_actor_with_data(data),
            (false, Some(limits)) => program.0.actor_with_limits_and_data((*limits).into(), data),
            (true, Some(limits)) => program
                .0
                .fixed_actor_with_limits_and_data((*limits).into(), data),
        };
        let mut actor = Actor {
            vm,
            tasks: HashMap::new(),
        };
        let mut directory = ACTORS.write().unwrap_or_else(|e| e.into_inner());
        if directory.try_reserve(1).is_err() {
            return ptr::null_mut();
        }
        actor.state().foreign.release = drop_actor_data;
        directory.insert(id, Arc::new(Mutex::new(actor)));
        ptr::without_provenance_mut(id)
    })
}

/// Replaces and drops old data synchronously. On failure the caller retains the new data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_set_actor_data(
    rt: *mut KagariRuntime,
    actor_data: *mut c_void,
    drop_actor_data: KagariDropFn,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        with_actor(rt, |actor| {
            actor.state().foreign = ForeignActorData {
                data: actor_data,
                release: drop_actor_data,
            };
            Ok(())
        })
    })
}

/// Free only while idle. Active runtimes cannot be destroyed by nested callbacks.
#[unsafe(no_mangle)]
pub extern "C" fn kagari_runtime_free(rt: *mut KagariRuntime) {
    guard(|| {
        let mut directory = ACTORS.write().unwrap_or_else(|e| e.into_inner());
        if directory
            .get(&rt.addr())
            .is_some_and(|actor| Arc::strong_count(actor) == 1)
        {
            let actor = directory.remove(&rt.addr());
            drop(directory);
            drop(actor);
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_call(
    rt: *mut KagariRuntime,
    func: *const KagariFunc,
    args: *const KagariVal,
    argc: usize,
    cancel: *const KagariCancel,
    out_ret: *mut KagariVal,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_ret)? };
        with_actor(rt, |actor| {
            // SAFETY: input records and handles remain immutable throughout the call.
            let (func, args, cancel) = unsafe { (read(func)?, slice(args, argc)?, token(cancel)) };
            if func.1 != KAGARI_CALL_SYNC {
                return Err(Failure::new(
                    KAGARI_ERR_BIND,
                    "expected a synchronous binding",
                ));
            }
            if args.len() != func.0.params().len() {
                return Err(Failure::invalid("argument count mismatch"));
            }
            // Mirror the SDK's inline argument capacity without bounding wider signatures.
            let mut inline = [const { Value::Unit }; 4];
            let mut spill = Vec::new();
            let values = if let Some(values) = inline.get_mut(..argc) {
                values
            } else {
                spill
                    .try_reserve_exact(argc)
                    .map_err(|_| Failure::invalid("too many arguments"))?;
                spill.resize_with(argc, || Value::Unit);
                &mut spill
            };
            for (value, arg) in values.iter_mut().zip(args) {
                cancel.check().map_err(Error::from)?;
                // SAFETY: caller initializes the member corresponding to each tag.
                *value = unsafe { actor.roots().decode(arg)? };
            }
            let result = actor
                .vm
                .call_dynamic_rooted_with_cancel(&func.0, values, &cancel)?;
            *out = actor.state().roots.encode(result)?;
            Ok(())
        })
    })
}

/// Invoke a retained callback on its actor, adopting any compatible publication.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_call_callback(
    rt: *mut KagariRuntime,
    callback: KagariRoot,
    args: *const KagariVal,
    argc: usize,
    cancel: *const KagariCancel,
    out_ret: *mut KagariVal,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_ret)? };
        with_actor(rt, |actor| {
            let Lease::Callback(callback) = actor.roots().get(callback)?.clone() else {
                return Err(Failure::invalid("expected callback root"));
            };
            let cancel = unsafe { token(cancel) };
            let args = unsafe { actor.roots().arguments(slice(args, argc)?, &cancel)? };
            let result = actor.vm.call_dynamic_callback(&callback, &args, &cancel)?;
            *out = actor.state().roots.encode(result)?;
            Ok(())
        })
    })
}

/// Unwraps one outer Core Result. Err is normal completion with the flag set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_run_entry(
    rt: *mut KagariRuntime,
    cancel: *const KagariCancel,
    out_ret: *mut KagariVal,
    out_is_script_err: *mut bool,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        // SAFETY: initialize both distinct outputs even when the other is missing.
        let (out, flag) = unsafe { (required(out_ret), required(out_is_script_err)) };
        let (out, flag) = (out?, flag?);
        with_actor(rt, |actor| {
            let cancel = unsafe { token(cancel) };
            let result = actor.vm.run_entry_with_cancel(&cancel)?;
            let (value, failed) = actor
                .vm
                .entry_dynamic_rooted(&result, &cancel)?
                .ok_or_else(|| Failure::new(KAGARI_ERR_UNSUPPORTED, "unsupported entry result"))?;
            *out = actor.state().roots.encode(value)?;
            *flag = failed;
            Ok(())
        })
    })
}

/// Read a public field. Missing or private names return KAGARI_ERR_BIND;
/// unsupported carriers return KAGARI_ERR_UNSUPPORTED. Returned roots are owned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_struct_get_field(
    rt: *mut KagariRuntime,
    root: KagariRoot,
    field_name: KagariSlice,
    out_val: *mut KagariVal,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_val)? };
        with_actor(rt, |actor| {
            let Lease::Struct(receiver) = actor.roots().get(root)?.clone() else {
                return Err(Failure::invalid("expected struct root"));
            };
            // SAFETY: caller retains the name bytes through this read.
            let name = unsafe { text(field_name)? };
            let value = actor
                .vm
                .get_struct_field_dynamic_rooted(&receiver, name, &CancellationToken::default())
                .map_err(|error| match error {
                    ReflectionAccessError::Fault(fault) => Failure::from(fault),
                    ReflectionAccessError::Missing => {
                        Failure::new(KAGARI_ERR_BIND, error.to_string())
                    }
                    ReflectionAccessError::Unsupported => {
                        Failure::new(KAGARI_ERR_UNSUPPORTED, error.to_string())
                    }
                    ReflectionAccessError::Generation => {
                        Failure::new(KAGARI_ERR_INVALID_STATE, error.to_string())
                    }
                    _ => Failure::invalid(error.to_string()),
                })?;
            *out = actor.state().roots.encode(value)?;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_root_clone(
    rt: *mut KagariRuntime,
    root: KagariRoot,
    out_copy: *mut KagariRoot,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_copy)? };
        with_actor(rt, |actor| {
            let roots = &mut actor.state().roots;
            *out = roots.insert(roots.get(root)?.clone())?;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn kagari_root_drop(rt: *mut KagariRuntime, root: KagariRoot) -> KagariStatus {
    run(None, || {
        with_actor(rt, |actor| actor.state().roots.remove(root))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_string_new(
    rt: *mut KagariRuntime,
    string: KagariSlice,
    out_root: *mut KagariRoot,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_root)? };
        with_actor(rt, |actor| {
            let root = actor.vm.root_string(unsafe { text(string)? })?;
            *out = actor.state().roots.insert(Lease::String(root))?;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_string_copy(
    rt: *mut KagariRuntime,
    root: KagariRoot,
    out_bytes: *mut *mut KagariBytes,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_bytes)? };
        with_actor(rt, |actor| {
            let Lease::String(root) = actor.roots().get(root)? else {
                return Err(Failure::invalid("expected string root"));
            };
            *out = owned(KagariBytes(actor.vm.borrow(root)?.as_bytes().to_vec()));
            Ok(())
        })
    })
}

#[cfg(kagari_capi_test)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_test_panic(
    rt: *mut KagariRuntime,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        with_actor(rt, |_| panic!("C11 poison probe"))
    })
}
