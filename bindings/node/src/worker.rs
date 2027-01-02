//! The worker owns the runtime lock. Only the outer request needs a TSFN
//! edge: a JS reentry waits on its own reply channel, servicing nested calls
//! on that channel rather than trying to pump a blocked event loop.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Weak,
        mpsc::{Receiver, Sender, channel},
    },
    thread::Builder,
};

use kagari::{Func, Value, advanced::CancellationToken};
use napi::{
    Env, Error, Result,
    bindgen_prelude::{External, Function},
};
use napi_derive::napi;
use parking_lot::Mutex;

use crate::{
    actor::Actor,
    error, fault,
    host::{Call, Dispatch, Invoke, Request, deliver, routed},
    tasks::{Bell, bell, ring},
    values::{Input, Output, args},
};

enum Event {
    Request(Box<Request>),
    Reply(Result<Value>),
}

enum Action {
    Return(Result<Value>),
    Invoke(Call),
    Shutdown,
}

struct Stop {
    cancel: CancellationToken,
    actions: Sender<Action>,
}

type Jobs = Arc<Mutex<Vec<Weak<Stop>>>>;

#[napi(catch_unwind)]
fn jobs(env: Env) -> Result<External<Jobs>> {
    let jobs = Jobs::default();
    env.add_env_cleanup_hook(jobs.clone(), |jobs| {
        for job in jobs.lock().drain(..).filter_map(|j| j.upgrade()) {
            let _ = job.actions.send(Action::Shutdown);
            job.cancel.cancel();
        }
    })?;
    Ok(External::new(jobs))
}

struct Port {
    events: Receiver<Event>,
    actions: Sender<Action>,
}

struct Worker {
    actor: Actor,
    func: Func,
    args: Vec<Value>,
    stop: Arc<Stop>,
    actions: Receiver<Action>,
    events: Sender<Event>,
    notify: Bell<false>,
}

fn closed<T>(_: T) -> Error {
    error("worker environment closed")
}

impl Worker {
    fn request(&self, request: Request, invoke: Option<&Invoke<'_>>, outer: bool) -> Result<Value> {
        self.events
            .send(Event::Request(Box::new(request)))
            .map_err(closed)?;
        if outer && !ring(&self.notify) {
            return Err(closed(()));
        }
        loop {
            match self.actions.recv().map_err(closed)? {
                Action::Shutdown => return Err(closed(())),
                Action::Return(v) => return v,
                Action::Invoke(call) => {
                    let result = routed(&|req, cx| self.request(req, cx, false), || {
                        invoke.ok_or_else(|| error("inactive context"))?(call)
                    });
                    self.events.send(Event::Reply(result)).map_err(closed)?;
                }
            }
        }
    }

    fn run(self) {
        let result = catch_unwind(AssertUnwindSafe(|| {
            routed(&|req, cx| self.request(req, cx, true), || {
                self.actor.run(|rt| {
                    rt.call_dynamic_with_cancel(&self.func, &self.args, &self.stop.cancel)
                        .map_err(fault)
                })
            })
        }))
        .unwrap_or_else(|_| Err(error("Panic:worker panicked")));
        if self.events.send(Event::Reply(result)).is_ok() {
            ring(&self.notify);
        }
    }
}

type Channels = (Sender<Event>, Receiver<Action>);

struct Connection(Mutex<Option<Channels>>, Port);

#[napi(catch_unwind)]
fn connection() -> External<Connection> {
    let (tx, events) = channel();
    let (actions, rx) = channel();
    External::new(Connection(
        Mutex::new(Some((tx, rx))),
        Port { events, actions },
    ))
}

#[napi(catch_unwind)]
fn off_thread(
    jobs: &External<Jobs>,
    conn: &External<Connection>,
    actor: &External<Actor>,
    func: &External<Func>,
    values: Vec<Input>,
    cancel: &External<CancellationToken>,
    notify: Function<'_, (), ()>,
) -> Result<()> {
    let (events, actions) = conn
        .0
        .lock()
        .take()
        .ok_or_else(|| error("connection consumed"))?;
    let stop = Arc::new(Stop {
        cancel: (**cancel).clone(),
        actions: conn.1.actions.clone(),
    });
    let mut jobs = jobs.lock();
    jobs.retain(|j| j.strong_count() != 0);
    jobs.push(Arc::downgrade(&stop));
    drop(jobs);
    let worker = Worker {
        actor: (**actor).clone(),
        func: (**func).clone(),
        args: args(values)?,
        stop,
        events,
        actions,
        notify: bell(notify)?,
    };
    // Node drains libuv work before running environment cleanup. A libuv job
    // waiting on JS here would deadlock worker.terminate() before our hook.
    Builder::new()
        .spawn(move || worker.run())
        .map(drop)
        .map_err(|e| error(e.to_string()))
}

impl Port {
    fn serve(&self, dispatch: &Dispatch<'_>, req: Request) -> Result<()> {
        let invoke = |call| {
            self.actions.send(Action::Invoke(call)).map_err(closed)?;
            loop {
                match self.events.recv().map_err(closed)? {
                    Event::Reply(v) => return v,
                    Event::Request(req) => self.serve(dispatch, *req)?,
                }
            }
        };
        let result = catch_unwind(AssertUnwindSafe(|| deliver(dispatch, req, Some(&invoke))))
            .unwrap_or_else(|_| Err(error("Panic:JS dispatch panicked")));
        self.actions.send(Action::Return(result)).map_err(closed)
    }
}

#[napi(catch_unwind)]
fn serve(conn: &External<Connection>, dispatch: Dispatch) -> Result<Option<Output>> {
    match conn.1.events.try_recv().map_err(closed)? {
        Event::Request(req) => conn.1.serve(&dispatch, *req).map(|()| None),
        Event::Reply(value) => value.map(|v| Some(v.into())),
    }
}
