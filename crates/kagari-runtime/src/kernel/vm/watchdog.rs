//! One activation's interrupt flag and the detached host timer endpoint.

use std::{
    sync::{Arc, Weak},
    task::{Wake, Waker},
};

use kagari_base::cancellation::{CancellationSubscription, CancellationToken};

/// A host timer can expire this request without owning or waking the actor.
#[must_use]
pub struct Watchdog(Weak<CancellationToken>);

impl Watchdog {
    /// Request cooperative interruption. After the activation ends (or the
    /// arm is replaced), a late expiration cannot affect subsequent work.
    pub fn expire(self) {
        if let Some(flag) = self.0.upgrade() {
            flag.cancel();
        }
    }
}

pub(in crate::kernel) struct Watch(Arc<CancellationToken>);

impl Watch {
    pub(in crate::kernel) fn arm() -> (Self, Watchdog) {
        let flag = Arc::new(CancellationToken::default());
        let endpoint = Watchdog(Arc::downgrade(&flag));
        (Self(flag), endpoint)
    }

    pub(super) fn expired(&self) -> bool {
        self.0.check().is_err()
    }
}

/// Forward into an execution-local token, never back into task or host state.
/// An unarmed execution uses its original token with no additional polling.
pub(in crate::kernel) struct ExecutionCancel<'a> {
    original: &'a CancellationToken,
    linked: Option<LinkedCancel>,
}

impl<'a> ExecutionCancel<'a> {
    pub(in crate::kernel) fn new(original: &'a CancellationToken, watch: Option<&Watch>) -> Self {
        let linked = watch.map(|watch| {
            let forward = Arc::new(Forward(CancellationToken::default()));
            let waker = Waker::from(forward.clone());
            LinkedCancel {
                forward,
                _original: original.subscribe(waker.clone()),
                _watch: watch.0.subscribe(waker),
            }
        });
        Self { original, linked }
    }

    pub(super) fn original(&self) -> &'a CancellationToken {
        self.original
    }

    pub(in crate::kernel) fn token(&self) -> &CancellationToken {
        self.linked
            .as_ref()
            .map_or(self.original, |linked| &linked.forward.0)
    }
}

struct LinkedCancel {
    forward: Arc<Forward>,
    _original: CancellationSubscription,
    _watch: CancellationSubscription,
}

struct Forward(CancellationToken);

impl Wake for Forward {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.cancel();
    }
}
