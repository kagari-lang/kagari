//! Private task notification, script outcomes and external completion.
//! Shared metadata carries Rust-owned data, never GC roots or edges.

pub(super) mod pair;
pub(super) mod ready;
pub(super) mod scope;
pub(super) mod script;

use std::{
    any::Any,
    collections::HashMap,
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, MutexGuard, Weak},
    task::Wake,
};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    code::{Descriptors, Revision},
    host::HostError,
    vm::{Fault, Value, conversion::element::Types, futures::reply::OwnedReply, valid_scalar},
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

/// Only the receiving actor keeps the descriptors selected for result conversion.
#[derive(Clone)]
pub(super) struct PendingFuture {
    state: Arc<PendingState>,
    descriptors: Option<Arc<Descriptors>>,
}

/// Only a typed host endpoint can attach independent string inputs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProducerOwner {
    Host,
    Worker,
}

struct PendingState {
    owner: ProducerOwner,
    result: Ty,
    wait: FutureWait,
    producer: Mutex<ProducerState>,
    cancellation: Option<CancellationToken>,
}

type Start = Box<dyn FnOnce(Completion) -> Result<(), HostError> + Send>;

enum ProducerState {
    /// Cold until the first drive takes the start callback.
    Pending(Option<Start>),
    /// The endpoint may drop while returning an error or unwinding. Only
    /// explicit publication may win before we know the startup result.
    Starting { abandoned: bool },
    /// Taking an owned reply leaves a closed slot. No second publication
    /// can win, even while the actor is still converting the first one.
    Published(Option<PendingOutcome>),
}

pub(super) enum PendingOutcome {
    Unit,
    Scalar(u64),
    String(Arc<String>),
    Owned(OwnedReply),
    HostFailure(Arc<HostError>),
    Cancelled,
}

impl ProducerState {
    fn read(&mut self) -> Option<PendingOutcome> {
        let Self::Published(outcome) = self else {
            return None;
        };
        Some(match outcome.as_ref()? {
            PendingOutcome::Unit => PendingOutcome::Unit,
            PendingOutcome::Scalar(bits) => PendingOutcome::Scalar(*bits),
            PendingOutcome::String(text) => PendingOutcome::String(text.clone()),
            PendingOutcome::Owned(_) => return outcome.take(),
            PendingOutcome::HostFailure(error) => PendingOutcome::HostFailure(error.clone()),
            PendingOutcome::Cancelled => PendingOutcome::Cancelled,
        })
    }
}

/// The unique producer; dropping it without a result unblocks every consumer.
pub(super) struct Completion(Endpoint);

enum Endpoint {
    Shared(Arc<PendingState>),
    /// A detached worker must not retain an abandoned single-use message.
    Owned(Weak<PendingState>),
}

impl PendingFuture {
    pub(super) fn new(result: Ty) -> Result<(Self, Completion), Fault> {
        if !is_string(&result) && !valid_scalar(&result, 0) {
            return Err(Fault::InvalidEntry);
        }
        let pending = Self::allocate(ProducerOwner::Host, result, None, None, None);
        let completion = pending.completion();
        Ok((pending, completion))
    }

    pub(super) fn owned(result: Ty, image: &Revision) -> Result<(Self, Completion), Fault> {
        let supported = matches!(
            result.kind(),
            TyKind::Struct(_) | TyKind::Enum(_) | TyKind::Tuple(_) | TyKind::Array(_)
        ) || Types::image(image).is_snapshot(&result);
        if !result.is_concrete() || !supported {
            return Err(Fault::InvalidEntry);
        }
        let pending = Self::allocate(
            ProducerOwner::Host,
            result,
            Some(image.code.descriptors.clone()),
            None,
            None,
        );
        let completion = pending.completion();
        Ok((pending, completion))
    }

    pub(super) fn cold(
        owner: ProducerOwner,
        result: Ty,
        descriptors: Option<Arc<Descriptors>>,
        cancellation: CancellationToken,
        start: impl FnOnce(Completion) -> Result<(), HostError> + Send + 'static,
    ) -> Self {
        Self::allocate(
            owner,
            result,
            descriptors,
            Some(Box::new(start)),
            Some(cancellation),
        )
    }

    fn allocate(
        owner: ProducerOwner,
        result: Ty,
        descriptors: Option<Arc<Descriptors>>,
        start: Option<Start>,
        cancellation: Option<CancellationToken>,
    ) -> Self {
        Self {
            state: Arc::new(PendingState {
                owner,
                result,
                wait: FutureWait::default(),
                producer: Mutex::new(ProducerState::Pending(start)),
                cancellation,
            }),
            descriptors,
        }
    }

    fn completion(&self) -> Completion {
        Completion(if self.descriptors.is_some() {
            Endpoint::Owned(Arc::downgrade(&self.state))
        } else {
            Endpoint::Shared(self.state.clone())
        })
    }

    pub(super) fn descriptors(&self) -> Option<&Arc<Descriptors>> {
        self.descriptors.as_ref()
    }

    pub(super) fn wait(&self) -> FutureWait {
        self.state.wait.clone()
    }

    pub(super) fn result(&self) -> &Ty {
        &self.state.result
    }

    pub(super) fn outcome(&self) -> Option<PendingOutcome> {
        lock(&self.state.producer).read()
    }

    /// First drive alone takes a cold Native producer. Drop the mutex before
    /// calling Rust code, which may complete or drop the endpoint inline.
    pub(super) fn poll_outcome(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<PendingOutcome>, Fault> {
        let start = {
            let mut producer = lock(&self.state.producer);
            match &mut *producer {
                ProducerState::Published(None) => return Err(Fault::InvalidEntry),
                ProducerState::Published(Some(_)) => return Ok(producer.read()),
                ProducerState::Starting { .. } => return Ok(None),
                ProducerState::Pending(start) => {
                    let Some(start) = start.take() else {
                        return Ok(None);
                    };
                    *producer = ProducerState::Starting { abandoned: false };
                    start
                }
            }
        };
        let endpoint = self.completion();
        match catch_unwind(AssertUnwindSafe(|| start(endpoint))) {
            Ok(result) => self.state.finish_start(result),
            Err(payload) => {
                self.state.finish_start(Err(HostError::new(
                    "Native producer panicked during startup",
                )));
                discard_panic(payload);
            }
        }
        if cancel.check().is_err() {
            // The Native start may cancel this drive before it can install a wait.
            self.retire();
            return Err(Fault::Cancelled);
        }
        Ok(self.outcome())
    }

    /// Retire an unresolved exclusive endpoint after its last waiter detaches.
    /// A host can still have cold string inputs invisible to the wait list.
    /// Workers and dynamic producers cannot create peers.
    pub(super) fn retire(&self) -> bool {
        if self.state.owner == ProducerOwner::Host && is_string(self.result()) {
            return false;
        }
        let previous = {
            let mut producer = lock(&self.state.producer);
            let state = lock(&self.state.wait.0);
            if matches!(*producer, ProducerState::Published(_)) || !state.waiters.is_empty() {
                return false;
            }
            mem::replace(
                &mut *producer,
                ProducerState::Published(Some(PendingOutcome::Cancelled)),
            )
        };
        self.state.notify(true);
        drop(previous);
        true
    }
}

impl PendingState {
    fn finish_start(&self, result: Result<(), HostError>) {
        if let Err(error) = result {
            self.publish(Some(PendingOutcome::HostFailure(Arc::new(error))));
            return;
        }
        let mut producer = lock(&self.producer);
        let ProducerState::Starting { abandoned } = *producer else {
            // Explicit completion or retirement already won.
            return;
        };
        if abandoned {
            *producer = ProducerState::Published(Some(PendingOutcome::Cancelled));
            drop(producer);
            self.notify(true);
        } else {
            *producer = ProducerState::Pending(None);
        }
    }

    /// Only implicit abandonment (`None`) defers to a possible startup failure.
    /// Explicit cancellation competes like any other reply, even during startup.
    fn publish(&self, outcome: Option<PendingOutcome>) -> bool {
        let cancelled = matches!(outcome, None | Some(PendingOutcome::Cancelled));
        {
            let mut producer = lock(&self.producer);
            match &mut *producer {
                ProducerState::Starting { abandoned } if outcome.is_none() => {
                    *abandoned = true;
                    return false;
                }
                ProducerState::Starting { .. } | ProducerState::Pending(None) => {}
                ProducerState::Published(_) | ProducerState::Pending(Some(_)) => return false,
            }
            *producer =
                ProducerState::Published(Some(outcome.unwrap_or(PendingOutcome::Cancelled)));
        }
        self.notify(cancelled);
        true
    }

    fn notify(&self, cancelled: bool) {
        if cancelled && let Some(cancellation) = &self.cancellation {
            cancellation.cancel();
        }
        self.wait.signal();
    }
}

impl Completion {
    fn shared(&self) -> Result<&Arc<PendingState>, Fault> {
        match &self.0 {
            Endpoint::Shared(state) => Ok(state),
            Endpoint::Owned(_) => Err(Fault::InvalidEntry),
        }
    }

    pub(super) fn builtin_result(&self) -> Result<BuiltinType, Fault> {
        match self.shared()?.result.kind() {
            TyKind::Builtin(kind) => Ok(*kind),
            _ => Err(Fault::InvalidCompletion),
        }
    }

    fn publish(&self, outcome: Option<PendingOutcome>) -> bool {
        match &self.0 {
            Endpoint::Shared(state) => state.publish(outcome),
            Endpoint::Owned(state) => state.upgrade().is_some_and(|state| state.publish(outcome)),
        }
    }

    /// Create another one-shot input for the same String producer.
    pub(super) fn string_waiter(&self) -> Result<PendingFuture, Fault> {
        let state = self.shared()?;
        if state.owner != ProducerOwner::Host || !is_string(&state.result) {
            return Err(Fault::InvalidEntry);
        }
        Ok(PendingFuture {
            state: state.clone(),
            descriptors: None,
        })
    }

    /// Publish a Rust-owned value without accessing any actor or managed result.
    pub(super) fn complete_string(&self, text: String) -> Result<bool, Fault> {
        let state = self.shared()?;
        if !is_string(&state.result) {
            return Err(Fault::InvalidEntry);
        }
        Ok(state.publish(Some(PendingOutcome::String(Arc::new(text)))))
    }

    pub(super) fn complete_owned(&self, reply: OwnedReply) -> Result<bool, Fault> {
        if !matches!(self.0, Endpoint::Owned(_)) {
            return Err(Fault::InvalidEntry);
        }
        Ok(self.publish(Some(PendingOutcome::Owned(reply))))
    }

    pub(super) fn fail(&self, error: HostError) -> bool {
        self.publish(Some(PendingOutcome::HostFailure(Arc::new(error))))
    }

    pub(super) fn cancel(&self) -> bool {
        self.publish(Some(PendingOutcome::Cancelled))
    }

    /// `Ok(false)` means this endpoint was already completed or retired.
    pub(super) fn complete(&self, value: Value) -> Result<bool, Fault> {
        let state = self.shared()?;
        let result = &state.result;
        let unit = matches!(result.kind(), TyKind::Builtin(BuiltinType::Unit));
        let outcome = match value {
            Value::Unit if unit => PendingOutcome::Unit,
            Value::Scalar(bits) if !unit && valid_scalar(result, bits) => {
                PendingOutcome::Scalar(bits)
            }
            _ => return Err(Fault::InvalidEntry),
        };
        Ok(state.publish(Some(outcome)))
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        self.publish(None);
    }
}

fn is_string(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::String))
}

/// Contain unwinds from payload destructors and reclaim secondary string panics.
pub(crate) fn discard_panic(payload: Box<dyn Any + Send>) {
    if let Err(nested) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        if nested.is::<&'static str>() || nested.is::<String>() {
            drop(nested);
        } else {
            // An arbitrary secondary payload could also unwind on drop.
            mem::forget(nested);
        }
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use std::{
        panic::panic_any,
        sync::{Arc, mpsc},
        thread,
    };

    use kagari_base::cancellation::CancellationToken;
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use crate::{
        code::{
            Published,
            tests::{empty_product, verify},
        },
        host::HostError,
        vm::{Fault, Value, futures::reply::OwnedReply},
    };

    use super::{Completion, PendingFuture, PendingOutcome, ProducerOwner, ready::ReadyQueue};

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
        assert!(matches!(
            completion.complete_owned(OwnedReply::new(vec![1_i32])),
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
    fn owned_reply_is_consumed_once_and_its_producer_never_pins_actor_code() {
        let cancel = CancellationToken::default();
        let staged = Published::link(verify(empty_product("owned-reply")), &cancel).unwrap();
        let code = Arc::downgrade(&staged.revision);
        let descriptors = Arc::downgrade(&staged.revision.code.descriptors);
        let result = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
        let (pending, completion) = PendingFuture::owned(result.clone(), &staged.revision).unwrap();
        let (orphan, detached) = PendingFuture::owned(result, &staged.revision).unwrap();
        drop(staged);
        assert!(code.upgrade().is_none());
        drop(orphan);
        assert!(
            !detached
                .complete_owned(OwnedReply::new(vec![1_i32]))
                .unwrap()
        );
        assert!(Arc::ptr_eq(
            pending.descriptors().unwrap(),
            &descriptors.upgrade().unwrap()
        ));
        assert!(matches!(
            completion.complete(Value::Unit),
            Err(Fault::InvalidEntry)
        ));
        let producer = thread::spawn(move || {
            assert!(
                completion
                    .complete_owned(OwnedReply::new(vec![2_i32]))
                    .unwrap()
            );
            completion
        })
        .join()
        .unwrap();
        assert!(matches!(pending.outcome(), Some(PendingOutcome::Owned(_))));
        assert!(matches!(
            pending.poll_outcome(&cancel),
            Err(Fault::InvalidEntry)
        ));
        assert!(!pending.retire());
        assert!(
            !producer
                .complete_owned(OwnedReply::new(vec![3_i32]))
                .unwrap()
        );
        drop(pending);
        assert!(descriptors.upgrade().is_none());
    }

    #[test]
    fn dropping_producer_wakes_a_waiter_with_a_terminal_cancellation() {
        let (pending, completion) = PendingFuture::new(Ty::builtin(BuiltinType::Unit)).unwrap();
        let ready = ReadyQueue::default();
        let ticket = ready.admit(1).unwrap();
        assert_eq!(ready.pop(), Some(1));
        let _registration = pending.wait().register(&ticket).unwrap();
        ticket.park();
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
            ProducerOwner::Worker,
            Ty::builtin(BuiltinType::String),
            None,
            producer.clone(),
            move |completion| {
                assert!(send.send(completion).is_ok());
                cancel_consumer.cancel();
                Ok(())
            },
        );
        assert!(matches!(
            pending.poll_outcome(&consumer),
            Err(Fault::Cancelled)
        ));
        assert!(producer.check().is_err());
        let detached = receive.try_recv().unwrap();
        assert!(matches!(detached.string_waiter(), Err(Fault::InvalidEntry)));
        assert!(!detached.complete_string("late".into()).unwrap());
    }

    fn start_unit(
        start: impl FnOnce(Completion) -> Result<(), HostError> + Send + 'static,
    ) -> (PendingOutcome, CancellationToken) {
        let token = CancellationToken::default();
        let pending = PendingFuture::cold(
            ProducerOwner::Host,
            Ty::builtin(BuiltinType::Unit),
            None,
            token.clone(),
            start,
        );
        let outcome = pending
            .poll_outcome(&CancellationToken::default())
            .unwrap()
            .unwrap();
        (outcome, token)
    }

    #[test]
    fn endpoint_drop_during_start_cancels_only_on_success() {
        let (outcome, token) = start_unit(|endpoint| {
            drop(endpoint);
            Err(HostError::new("queue full"))
        });
        assert!(matches!(
            outcome,
            PendingOutcome::HostFailure(error) if error.message() == "queue full"
        ));
        assert!(token.check().is_ok());

        let (outcome, token) = start_unit(|endpoint| {
            thread::spawn(move || drop(endpoint)).join().unwrap();
            Ok(())
        });
        assert!(matches!(outcome, PendingOutcome::Cancelled));
        assert!(token.check().is_err());
    }

    #[test]
    fn explicit_cancel_wins_during_start_even_if_startup_later_fails() {
        let (send, receive) = mpsc::channel();
        let (outcome, token) = start_unit(move |endpoint| {
            send.send((endpoint.cancel(), endpoint.cancel())).unwrap();
            Err(HostError::new("too late"))
        });
        assert_eq!(receive.try_recv().unwrap(), (true, false));
        assert!(matches!(outcome, PendingOutcome::Cancelled));
        assert!(token.check().is_err());
    }

    #[test]
    fn startup_failure_closes_a_transferred_endpoint_but_preserves_an_earlier_reply() {
        let (send, receive) = mpsc::channel();
        let (outcome, _) = start_unit(move |endpoint| {
            assert!(send.send(endpoint).is_ok());
            Err(HostError::new("dispatcher failed"))
        });
        assert!(matches!(
            outcome,
            PendingOutcome::HostFailure(error) if error.message() == "dispatcher failed"
        ));
        assert!(!receive.try_recv().unwrap().complete(Value::Unit).unwrap());

        let (outcome, _) = start_unit(|endpoint| {
            assert!(endpoint.complete(Value::Unit).unwrap());
            Err(HostError::new("too late"))
        });
        assert!(matches!(outcome, PendingOutcome::Unit));
    }

    struct PanickingPayload;

    impl Drop for PanickingPayload {
        fn drop(&mut self) {
            panic!("payload destructor")
        }
    }

    #[test]
    fn startup_unwind_reports_host_failure_even_if_the_payload_panics_on_drop() {
        let (outcome, _) = start_unit(|_endpoint| panic_any(PanickingPayload));
        assert!(matches!(
            outcome,
            PendingOutcome::HostFailure(error) if error.message().contains("producer panicked")
        ));
    }
}
