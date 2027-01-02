use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Wake, Waker},
};

use kagari::{
    DriveStatus, DynamicCompletion, DynamicTask, Func, ValType,
    advanced::{CancellationToken, HostError},
};
use napi::{
    Result, Status,
    bindgen_prelude::{External, Function},
    threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode},
};
use napi_derive::napi;

use crate::{
    actor::{Actor, owned},
    error, fault,
    host::{Dispatch, local},
    values::{Input, Output, args},
};

pub(crate) type Bell<const WEAK: bool> = ThreadsafeFunction<(), (), (), Status, false, WEAK, 1>;

pub(crate) fn bell<const WEAK: bool>(notify: Function<'_, (), ()>) -> Result<Bell<WEAK>> {
    notify
        .build_threadsafe_function::<()>()
        .weak::<WEAK>()
        .max_queue_size::<1>()
        .build()
}

// A bounded TSFN carries only an edge, never an actor, result or JS pointer.
// A full queue already contains the same notification. Closing is terminal.
pub(crate) fn ring<const WEAK: bool>(notify: &Bell<WEAK>) -> bool {
    match notify.call((), ThreadsafeFunctionCallMode::NonBlocking) {
        Status::Ok | Status::QueueFull => true,
        Status::Closing => false,
        _ => false,
    }
}

struct Notify<const WEAK: bool>(Bell<WEAK>);

impl<const WEAK: bool> Wake for Notify<WEAK> {
    fn wake(self: Arc<Self>) {
        ring(&self.0);
    }
}

#[napi(catch_unwind)]
fn arm(actor: &External<Actor>, notify: Function<'_, (), ()>, keep_alive: bool) -> Result<()> {
    let waker = if keep_alive {
        Waker::from(Arc::new(Notify(bell::<false>(notify)?)))
    } else {
        Waker::from(Arc::new(Notify(bell::<true>(notify)?)))
    };
    actor.run(|rt| {
        rt.set_task_waker(waker);
        Ok(())
    })
}

#[napi(catch_unwind)]
fn drive(actor: &External<Actor>, dispatch: Dispatch) -> Result<&'static str> {
    local(dispatch, || {
        actor.run(|rt| {
            Ok(match rt.drive_ready().map_err(fault)? {
                DriveStatus::Idle => "Idle",
                DriveStatus::Runnable => "Runnable",
                DriveStatus::Waiting => "Waiting",
            })
        })
    })
}

#[napi(catch_unwind)]
fn submit(
    actor: &External<Actor>,
    func: &External<Func>,
    values: Vec<Input>,
    cancel: &External<CancellationToken>,
    dispatch: Dispatch,
) -> Result<External<Option<DynamicTask>>> {
    let values = args(values)?;
    local(dispatch, || {
        actor.run(|rt| {
            rt.submit_dynamic_with_cancel(func, &values, cancel)
                .map(|task| External::new(Some(task)))
                .map_err(fault)
        })
    })
}

#[napi(catch_unwind)]
fn poll(task: &External<Option<DynamicTask>>) -> Result<bool> {
    task.as_ref()
        .as_ref()
        .map(DynamicTask::is_ready)
        .ok_or_else(|| error("task consumed"))
}

#[napi(catch_unwind)]
fn cancel_task(task: &External<Option<DynamicTask>>) {
    if let Some(task) = &**task {
        task.cancel();
    }
}

#[napi(catch_unwind)]
fn take(actor: &External<Actor>, task: &mut External<Option<DynamicTask>>) -> Result<Output> {
    actor.run(|rt| {
        if task.as_ref().as_ref().is_some_and(|task| !task.is_ready()) {
            return Err(error("task pending"));
        }
        let task = task.take().ok_or_else(|| error("task consumed"))?;
        let value = rt
            .read_dynamic_task(&task)
            .map_err(fault)?
            .ok_or_else(|| error("missing result"))?;
        owned(rt, value).map(Into::into)
    })
}

pub(crate) struct Completion {
    token: CancellationToken,
    endpoint: DynamicCompletion,
    result: ValType,
    claimed: AtomicBool,
}

impl Completion {
    pub(crate) fn new(
        token: CancellationToken,
        endpoint: DynamicCompletion,
        result: ValType,
    ) -> Arc<Self> {
        Arc::new(Self {
            token,
            endpoint,
            result,
            claimed: AtomicBool::new(false),
        })
    }

    fn finish(&self, f: impl FnOnce(&DynamicCompletion) -> Result<bool>) -> Result<&'static str> {
        if self.claimed.swap(true, Ordering::AcqRel) {
            return Ok("AlreadyCompleted");
        }
        Ok(if f(&self.endpoint)? {
            "Accepted"
        } else {
            "Retired"
        })
    }

    pub(crate) fn reject(&self, message: String) -> Result<&'static str> {
        self.finish(|done| Ok(done.fail(HostError::new(message))))
    }
}

#[napi(catch_unwind)]
fn cancelled(done: &External<Arc<Completion>>) -> bool {
    done.token.check().is_err()
}

#[napi(catch_unwind)]
fn subscribe(
    done: &External<Arc<Completion>>,
    notify: Function<'_, (), ()>,
) -> Result<External<Box<dyn Send + Sync>>> {
    let subscription = done
        .token
        .subscribe(Waker::from(Arc::new(Notify(bell::<true>(notify)?))));
    Ok(External::new(Box::new(subscription)))
}

#[napi(catch_unwind)]
fn resolve(done: &External<Arc<Completion>>, value: Input) -> Result<&'static str> {
    let value = value.value()?;
    if value.ty() != done.result {
        return Err(error("invalid completion type"));
    }
    done.finish(|done| done.complete(value).map_err(fault))
}

#[napi(catch_unwind)]
fn reject(done: &External<Arc<Completion>>, message: Option<String>) -> Result<&'static str> {
    if let Some(message) = message {
        done.reject(message)
    } else {
        done.finish(|done| Ok(done.cancel()))
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use std::{
        fs::read_to_string,
        sync::{Barrier, mpsc::channel},
        thread::scope,
    };

    use kagari::{
        DriveStatus, Engine, NativeModule, RuntimeErrorKind, ValType, Value,
        advanced::CancellationToken,
    };

    use super::Completion;
    use crate::fault;

    #[test]
    fn concurrent_producers_and_actor_retirement() {
        let (send, recv) = channel();
        let mut module = NativeModule::builder("game");
        module
            .dynamic_pending_func(
                "request",
                &[ValType::I32],
                ValType::I32,
                move |_, token, endpoint| {
                    send.send(Completion::new(token, endpoint, ValType::I32))
                        .unwrap();
                },
            )
            .unwrap();
        module
            .dynamic_pending_func(
                "translate",
                &[ValType::String],
                ValType::String,
                |_, _, endpoint| {
                    endpoint.cancel();
                },
            )
            .unwrap();
        let source = read_to_string("../../crates/kagari-capi/tests/fixtures/async.kgr").unwrap();
        let program = Engine::builder()
            .add_module(module.build().unwrap())
            .unwrap()
            .build()
            .unwrap()
            .compile(&source)
            .unwrap();
        let fetch = program.async_function("fetch").unwrap();
        for shutdown in [false, true] {
            let mut actor = program.actor_with_data(());
            let task = actor
                .submit_dynamic_with_cancel(&fetch, &[Value::I32(1)], &CancellationToken::default())
                .unwrap();
            assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Waiting);
            let completion = recv.recv().unwrap();
            let start = Barrier::new(3);
            scope(|threads| {
                let resolve = threads.spawn(|| {
                    start.wait();
                    completion
                        .finish(|done| done.complete(Value::I32(41)).map_err(fault))
                        .unwrap()
                });
                let cancel = threads.spawn(|| {
                    start.wait();
                    completion.finish(|done| Ok(done.cancel())).unwrap()
                });
                start.wait();
                if shutdown {
                    drop(actor);
                } else {
                    task.cancel();
                    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
                    assert_eq!(
                        actor.read_dynamic_task(&task).unwrap_err().kind(),
                        RuntimeErrorKind::Cancelled
                    );
                }
                let mut outcomes = [resolve.join().unwrap(), cancel.join().unwrap()];
                outcomes.sort();
                assert!(matches!(
                    outcomes,
                    ["Accepted", "AlreadyCompleted"] | ["AlreadyCompleted", "Retired"]
                ));
            });
        }
    }
}
