//! Private task notification, script outcomes and external completion.
//! Shared metadata carries Rust-owned data, never GC roots or edges.

pub(super) mod pair;
pub(super) mod ready;
pub(super) mod scope;
pub(super) mod script;

use std::{
    collections::HashMap,
    mem,
    sync::{Arc, Mutex, MutexGuard, Weak},
    task::Wake,
};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    host::HostError,
    kernel::vm::{Fault, Value, valid_scalar},
};

use self::ready::Ticket;

/// One-shot readiness latch. The producer publishes the outcome before signaling.
#[derive(Clone, Default)]
pub(super) struct FutureWait(Arc<Mutex<WaitState>>);

#[derive(Default)]
struct WaitState {
    ready: bool,
    waiters: HashMap<usize, Weak<Ticket>>,
}

pub(super) struct Registration {
    wait: FutureWait,
    key: usize,
}

impl FutureWait {
    pub(super) fn signal(&self) {
        let waiters = {
            let mut state = lock(&self.0);
            if state.ready {
                return;
            }
            state.ready = true;
            mem::take(&mut state.waiters)
        };
        for ticket in waiters.values().filter_map(Weak::upgrade) {
            ticket.wake();
        }
    }

    pub(super) fn register(&self, ticket: &Arc<Ticket>) -> Result<Registration, Fault> {
        let mut state = lock(&self.0);
        // The owned ticket and then the weak registration preserve allocation
        // identity across independent actors and until removal of the waiter.
        let key = Arc::as_ptr(ticket) as usize;
        if state.ready {
            drop(state);
            ticket.wake_by_ref();
        } else {
            state
                .waiters
                .try_reserve(1)
                .map_err(|_| Fault::AllocationFailure)?;
            let previous = state.waiters.insert(key, Arc::downgrade(ticket));
            debug_assert!(previous.is_none());
        }
        Ok(Registration {
            wait: self.clone(),
            key,
        })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        lock(&self.wait.0).waiters.remove(&self.key);
    }
}

/// A checked external Future with a single cached producer outcome.
#[derive(Clone)]
pub(super) struct PendingFuture(Arc<PendingState>);

struct PendingState {
    result: Ty,
    wait: FutureWait,
    producer: Mutex<ProducerState>,
    cancellation: Option<CancellationToken>,
}

type Start = Box<dyn FnOnce(Completion) + Send>;

struct ProducerState {
    start: Option<Start>,
    outcome: Option<PendingOutcome>,
}

#[derive(Clone)]
pub(super) enum PendingOutcome {
    Unit,
    Scalar(u64),
    String(Arc<String>),
    HostFailure(Arc<HostError>),
    Cancelled,
}

/// The unique producer; dropping it without a result unblocks every consumer.
pub(super) struct Completion {
    pending: PendingFuture,
}

impl PendingFuture {
    pub(super) fn new(result: Ty) -> Result<(Self, Completion), Fault> {
        if !is_string(&result) && !valid_scalar(&result, 0) {
            return Err(Fault::InvalidEntry);
        }
        let pending = Self::allocate(result, None, None);
        Ok((pending.clone(), Completion { pending }))
    }

    pub(super) fn cold(
        result: Ty,
        cancellation: Option<CancellationToken>,
        start: impl FnOnce(Completion) + Send + 'static,
    ) -> Self {
        Self::allocate(result, Some(Box::new(start)), cancellation)
    }

    fn allocate(result: Ty, start: Option<Start>, cancellation: Option<CancellationToken>) -> Self {
        Self(Arc::new(PendingState {
            result,
            wait: FutureWait::default(),
            producer: Mutex::new(ProducerState {
                start,
                outcome: None,
            }),
            cancellation,
        }))
    }

    pub(super) fn wait(&self) -> FutureWait {
        self.0.wait.clone()
    }

    pub(super) fn result(&self) -> &Ty {
        &self.0.result
    }

    pub(super) fn outcome(&self) -> Option<PendingOutcome> {
        lock(&self.0.producer).outcome.clone()
    }

    /// First drive alone takes a cold Native producer. Drop the mutex before
    /// calling Rust code, which may complete or drop the endpoint inline.
    pub(super) fn poll_outcome(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<PendingOutcome>, Fault> {
        let start = {
            let mut producer = lock(&self.0.producer);
            match producer.start.take() {
                Some(start) => start,
                None => return Ok(producer.outcome.clone()),
            }
        };
        start(Completion {
            pending: self.clone(),
        });
        if cancel.check().is_err() {
            // The Native start may cancel this drive before it can install a wait.
            self.retire();
            return Err(Fault::Cancelled);
        }
        Ok(self.outcome())
    }

    /// Retire an unresolved scalar/unit endpoint after its last waiter detaches.
    /// A String producer is independently owned: peers can still be cold and
    /// therefore invisible to the registration list.
    pub(super) fn retire(&self) -> bool {
        if is_string(self.result()) {
            return false;
        }
        let unstarted = {
            let mut producer = lock(&self.0.producer);
            let state = lock(&self.0.wait.0);
            if producer.outcome.is_some() || !state.waiters.is_empty() {
                return false;
            }
            producer.outcome = Some(PendingOutcome::Cancelled);
            producer.start.take()
        };
        self.notify(true);
        drop(unstarted);
        true
    }

    fn publish(&self, outcome: PendingOutcome) -> bool {
        let cancelled = matches!(outcome, PendingOutcome::Cancelled);
        {
            let mut producer = lock(&self.0.producer);
            if producer.outcome.is_some() {
                return false;
            }
            producer.outcome = Some(outcome);
        }
        self.notify(cancelled);
        true
    }

    fn notify(&self, cancelled: bool) {
        if cancelled && let Some(cancellation) = &self.0.cancellation {
            cancellation.cancel();
        }
        self.0.wait.signal();
    }
}

impl Completion {
    /// Create another one-shot input for the same String producer.
    pub(super) fn string_waiter(&self) -> Result<PendingFuture, Fault> {
        if !is_string(self.pending.result()) {
            return Err(Fault::InvalidEntry);
        }
        Ok(self.pending.clone())
    }

    /// Publish a Rust-owned value without accessing any actor or managed result.
    pub(super) fn complete_string(&self, text: String) -> Result<bool, Fault> {
        if !is_string(self.pending.result()) {
            return Err(Fault::InvalidEntry);
        }
        Ok(self.pending.publish(PendingOutcome::String(Arc::new(text))))
    }

    pub(super) fn fail(&self, error: HostError) -> bool {
        self.pending
            .publish(PendingOutcome::HostFailure(Arc::new(error)))
    }

    /// `Ok(false)` means this endpoint was already completed or retired.
    pub(super) fn complete(&self, value: Value) -> Result<bool, Fault> {
        let result = self.pending.result();
        let unit = matches!(result.kind(), TyKind::Builtin(BuiltinType::Unit));
        let outcome = match value {
            Value::Unit if unit => PendingOutcome::Unit,
            Value::Scalar(bits) if !unit && valid_scalar(result, bits) => {
                PendingOutcome::Scalar(bits)
            }
            _ => return Err(Fault::InvalidEntry),
        };
        Ok(self.pending.publish(outcome))
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        self.pending.publish(PendingOutcome::Cancelled);
    }
}

fn is_string(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::String))
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, thread};

    use kagari_base::cancellation::CancellationToken;
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use crate::kernel::vm::{Fault, Value};

    use super::{PendingFuture, PendingOutcome, ready::ReadyQueue};

    #[test]
    fn pending_completion_checks_scalar_width_and_is_shared_once() {
        let (pending, completion) = PendingFuture::new(Ty::builtin(BuiltinType::Bool)).unwrap();
        let alias = pending.clone();
        assert!(matches!(
            completion.complete(Value::Scalar(2)),
            Err(Fault::InvalidEntry)
        ));
        assert!(matches!(
            completion.complete_string(String::new()),
            Err(Fault::InvalidEntry)
        ));
        assert!(pending.outcome().is_none());
        assert!(completion.complete(Value::Scalar(1)).unwrap());
        assert!(!completion.complete(Value::Scalar(0)).unwrap());
        assert!(!pending.retire());
        drop(completion);
        assert!(matches!(pending.outcome(), Some(PendingOutcome::Scalar(1))));
        assert!(matches!(alias.outcome(), Some(PendingOutcome::Scalar(1))));
    }

    #[test]
    fn dropping_producer_wakes_a_waiter_with_a_terminal_cancellation() {
        let (pending, completion) = PendingFuture::new(Ty::builtin(BuiltinType::Unit)).unwrap();
        let ready = ReadyQueue::default();
        let ticket = ready.admit(1).unwrap();
        assert_eq!(ready.pop(), Some(1));
        let _registration = pending.wait().register(&ticket).unwrap();
        ticket.park(false);
        assert!(!ready.has_ready());

        thread::spawn(move || drop(completion)).join().unwrap();
        assert_eq!(ready.pop(), Some(1));
        assert!(matches!(pending.outcome(), Some(PendingOutcome::Cancelled)));
        ticket.retire();
        assert!(!ready.has_ready());
    }

    #[test]
    fn last_waiter_retires_unresolved_endpoint_without_allowing_late_completion() {
        let (pending, completion) = PendingFuture::new(Ty::builtin(BuiltinType::Unit)).unwrap();
        let queue = ReadyQueue::default();
        let cancelled = queue.admit(1).unwrap();
        let peer = queue.admit(2).unwrap();
        let wait = pending.wait();
        let first = wait.register(&cancelled).unwrap();
        let second = wait.register(&peer).unwrap();
        drop(first);
        assert!(!pending.retire());
        assert!(pending.outcome().is_none());
        drop(second);
        assert!(pending.retire());
        assert!(!pending.retire());
        assert!(!completion.complete(Value::Unit).unwrap());
        assert!(matches!(pending.outcome(), Some(PendingOutcome::Cancelled)));
    }

    #[test]
    fn cancelled_native_start_retires_before_a_wait_is_registered() {
        let consumer = CancellationToken::default();
        let producer = CancellationToken::default();
        let cancel_consumer = consumer.clone();
        let (send, receive) = mpsc::channel();
        let pending = PendingFuture::cold(
            Ty::builtin(BuiltinType::I32),
            Some(producer.clone()),
            move |completion| {
                assert!(send.send(completion).is_ok());
                cancel_consumer.cancel();
            },
        );
        assert!(matches!(
            pending.poll_outcome(&consumer),
            Err(Fault::Cancelled)
        ));
        assert!(producer.check().is_err());
        let detached = receive.try_recv().unwrap();
        assert!(!detached.complete(Value::Scalar(42)).unwrap());
    }
}
