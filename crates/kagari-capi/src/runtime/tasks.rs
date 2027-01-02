//! Actor-owned task keys never expose the driver's task addresses or queue.
use std::{
    ffi::c_void,
    ptr,
    sync::Arc,
    task::{Wake, Waker},
};

use kagari::{DriveStatus, DynamicTask};

use super::{Actor, ForeignActorData, KagariDropFn, KagariRuntime, next_id, with_actor};
use crate::{
    abi::{
        Failure, KAGARI_ERR_BIND, KAGARI_ERR_INVALID_STATE, KagariCancel, KagariError,
        KagariStatus, Result, errors, guard, read, required, run, slice, token,
    },
    program::{KAGARI_CALL_ASYNC, KagariFunc},
    value::KagariVal,
};

pub type KagariDriveStatus = u32;
pub const KAGARI_DRIVE_IDLE: u32 = 0;
pub const KAGARI_DRIVE_RUNNABLE: u32 = 1;
pub const KAGARI_DRIVE_WAITING: u32 = 2;

pub struct KagariTask {
    _opaque: (),
}

pub type KagariWakeFn = Option<unsafe extern "C" fn(*mut c_void)>;

struct Notification {
    wake: unsafe extern "C" fn(*mut c_void),
    owner: ForeignActorData,
}

// SAFETY: registration requires thread-safe userdata. The queue removes the
// one-shot waker before calling it; the Arc pins its owner through notification.
unsafe impl Sync for Notification {}

impl Wake for Notification {
    fn wake(self: Arc<Self>) {
        // SAFETY: caller guarantees validity on the notifying thread until final release.
        unsafe { (self.wake)(self.owner.data) };
    }
}

/// Arm one notification. May fire immediately or on any thread. Schedule a drive,
/// do not reenter the actor. Success transfers thread-safe userdata; its destructor
/// runs on final release after any in-flight wake. Re-arm before sleeping.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_set_waker(
    rt: *mut KagariRuntime,
    wake_cb: KagariWakeFn,
    actor_userdata: *mut c_void,
    drop_actor_userdata: KagariDropFn,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        with_actor(rt, |actor| {
            let wake = wake_cb.ok_or_else(|| Failure::invalid("null waker"))?;
            actor.vm.set_task_waker(Waker::from(Arc::new(Notification {
                wake,
                owner: ForeignActorData {
                    data: actor_userdata,
                    release: drop_actor_userdata,
                },
            })));
            Ok(())
        })
    })
}

/// The token covers factory execution and admission only. After submission use
/// kagari_task_cancel. The runtime reclaims outstanding task handles on shutdown.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_submit(
    rt: *mut KagariRuntime,
    async_func: *const KagariFunc,
    args: *const KagariVal,
    argc: usize,
    admit_cancel: *const KagariCancel,
    out_task: *mut *mut KagariTask,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_task)? };
        with_actor(rt, |actor| {
            let func = unsafe { read(async_func)? };
            if func.1 != KAGARI_CALL_ASYNC {
                return Err(Failure::new(KAGARI_ERR_BIND, "expected an async binding"));
            }
            if argc != func.0.params().len() {
                return Err(Failure::invalid("argument count mismatch"));
            }
            let cancel = unsafe { token(admit_cancel) };
            let args = unsafe { actor.roots().arguments(slice(args, argc)?, &cancel)? };
            let full = || Failure::new(KAGARI_ERR_INVALID_STATE, "task table exhausted");
            let id = next_id().ok_or_else(full)?;
            actor.tasks.try_reserve(1).map_err(|_| full())?;
            let task = actor
                .vm
                .submit_dynamic_with_cancel(&func.0, &args, &cancel)?;
            actor.tasks.insert(id, task);
            *out = ptr::without_provenance_mut(id);
            Ok(())
        })
    })
}

/// Drive until idle, waiting, or more runnable work. Inspect task outcomes separately.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_runtime_drive_ready(
    rt: *mut KagariRuntime,
    out_status: *mut KagariDriveStatus,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_status)? };
        with_actor(rt, |actor| {
            *out = match actor.vm.drive_ready()? {
                DriveStatus::Idle => KAGARI_DRIVE_IDLE,
                DriveStatus::Runnable => KAGARI_DRIVE_RUNNABLE,
                DriveStatus::Waiting => KAGARI_DRIVE_WAITING,
            };
            Ok(())
        })
    })
}

impl Actor {
    fn task(&self, key: *const KagariTask) -> Result<&DynamicTask> {
        self.tasks
            .get(&key.addr())
            .ok_or_else(|| Failure::new(KAGARI_ERR_INVALID_STATE, "expired or foreign task"))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_task_poll(
    rt: *mut KagariRuntime,
    task: *const KagariTask,
    out_ready: *mut bool,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_ready)? };
        with_actor(rt, |actor| {
            *out = actor.task(task)?.is_ready();
            Ok(())
        })
    })
}

/// Consume a terminal outcome (including errors). Pending tasks remain usable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_task_take_result(
    rt: *mut KagariRuntime,
    task: *mut KagariTask,
    out_ret: *mut KagariVal,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        let out = unsafe { required(out_ret)? };
        with_actor(rt, |actor| {
            if !actor.task(task)?.is_ready() {
                return Err(Failure::new(KAGARI_ERR_INVALID_STATE, "task still pending"));
            }
            let task = actor
                .tasks
                .remove(&task.addr())
                .expect("checked actor task");
            let result = actor
                .vm
                .read_dynamic_task(&task)?
                .expect("terminal result is stable");
            *out = actor.state().roots.encode(result)?;
            Ok(())
        })
    })
}

/// Request cancellation. Drive again to retire the wait and observe its outcome.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagari_task_cancel(
    rt: *mut KagariRuntime,
    task: *mut KagariTask,
    out_err: *mut *mut KagariError,
) -> KagariStatus {
    run(unsafe { errors(out_err) }, || {
        with_actor(rt, |actor| {
            actor.task(task)?.cancel();
            Ok(())
        })
    })
}

/// Discard an observation handle without cancelling execution. No-op after take.
#[unsafe(no_mangle)]
pub extern "C" fn kagari_task_free(rt: *mut KagariRuntime, task: *mut KagariTask) {
    guard(|| {
        let _ = with_actor(rt, |actor| {
            actor.tasks.remove(&task.addr());
            Ok(())
        });
    });
}
