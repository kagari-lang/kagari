use std::{
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::Waker,
};

#[derive(Debug, Default)]
struct CancellationState {
    cancelled: AtomicBool,
    subscribers: Mutex<Vec<Weak<WakeRegistration>>>,
}

#[derive(Debug)]
struct WakeRegistration(Waker);

/// Keep a cancellation wake registered for the lifetime of an operation.
/// The token retains only a weak registration, so completed work is not kept alive.
#[derive(Debug)]
pub struct CancellationSubscription {
    _registration: Arc<WakeRegistration>,
}

/// Shared cooperative cancellation for analysis and execution scopes.
///
/// Polling an unshared default token needs no allocation. A clone, cancellation
/// or subscription establishes one shared identity for this scope only.
#[derive(Debug, Default)]
pub struct CancellationToken(OnceLock<Arc<CancellationState>>);

impl Clone for CancellationToken {
    fn clone(&self) -> Self {
        Self(OnceLock::from(self.state().clone()))
    }
}

impl PartialEq for CancellationToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(self.state(), other.state())
    }
}

impl Eq for CancellationToken {}

impl CancellationToken {
    fn state(&self) -> &Arc<CancellationState> {
        self.0.get_or_init(Arc::default)
    }

    /// Borrow the read-only signal for synchronous native execution.
    /// The address stays valid through the borrow. Readers must use an
    /// atomic byte load and may not write or retain this pointer.
    pub fn flag(&self) -> *const AtomicBool {
        &self.state().cancelled
    }

    pub fn cancel(&self) {
        let state = self.state();
        if state.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        let subscribers = {
            let mut entries = state.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            let subscribers = entries.iter().filter_map(Weak::upgrade).collect::<Vec<_>>();
            entries.clear();
            subscribers
        };
        // A host waker may run arbitrary host code. Never invoke it under a lock.
        for subscriber in subscribers {
            subscriber.0.wake_by_ref();
        }
    }

    #[inline]
    pub fn check(&self) -> Result<(), Cancelled> {
        // A state still being initialized cannot have completed cancellation.
        if self
            .0
            .get()
            .is_some_and(|state| state.cancelled.load(Ordering::Relaxed))
        {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }

    /// Register before waiting. Cancellation racing with registration cannot be
    /// lost; duplicate wakeups are permitted and never resume work directly.
    pub fn subscribe(&self, waker: Waker) -> CancellationSubscription {
        let registration = Arc::new(WakeRegistration(waker));
        {
            let mut subscribers = self
                .state()
                .subscribers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            subscribers.retain(|entry| entry.strong_count() != 0);
            subscribers.push(Arc::downgrade(&registration));
        }
        if self.check().is_err() {
            registration.0.wake_by_ref();
        }
        CancellationSubscription {
            _registration: registration,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::atomic::AtomicUsize, task::Wake};

    #[derive(Default)]
    struct Counter(AtomicUsize);

    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn cancellation_subscription_covers_registration_order_and_retirement() {
        let token = CancellationToken::default();
        let sibling = CancellationToken::default();
        let handle = token.clone();
        assert_eq!(handle, token);
        assert_ne!(handle, sibling);
        let retired = Arc::new(Counter::default());
        drop(token.subscribe(Waker::from(retired.clone())));
        let live = Arc::new(Counter::default());
        let _subscription = token.subscribe(Waker::from(live.clone()));
        handle.cancel();
        token.cancel();
        assert_eq!(sibling.check(), Ok(()));
        assert_eq!(retired.0.load(Ordering::Relaxed), 0);
        assert_eq!(live.0.load(Ordering::Relaxed), 1);
        let late = Arc::new(Counter::default());
        let _late = token.subscribe(Waker::from(late.clone()));
        assert_eq!(late.0.load(Ordering::Relaxed), 1);
        assert!(token.check().is_err());
    }
}
