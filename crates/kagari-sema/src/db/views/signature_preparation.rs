//! One signature producer at a time for an immutable project view.

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::{
    sync::{Arc, Condvar, Mutex},
    task::{Wake, Waker},
};

#[derive(Debug, Default)]
pub(super) struct SignaturePreparation {
    preparing: Mutex<bool>,
    ready: Condvar,
}

impl SignaturePreparation {
    pub(super) fn claim(
        self: &Arc<Self>,
        published: impl Fn() -> bool,
        cancel: &CancellationToken,
    ) -> Result<Option<Claim<'_>>, Cancelled> {
        // Subscribe before acquiring the mutex. An already-cancelled token wakes
        // synchronously, and the wake needs this mutex to avoid a lost signal.
        let _wake = cancel.subscribe(Waker::from(self.clone()));
        let mut preparing = self.preparing.lock().expect("signature claim mutex");
        loop {
            cancel.check()?;
            if published() {
                return Ok(None);
            }
            if !*preparing {
                *preparing = true;
                return Ok(Some(Claim(self)));
            }
            #[cfg(test)]
            checkpoint(Checkpoint::SignatureWait);
            preparing = self.ready.wait(preparing).expect("signature claim mutex");
        }
    }
}

impl Wake for SignaturePreparation {
    fn wake(self: Arc<Self>) {
        let _preparing = self.preparing.lock().expect("signature claim mutex");
        self.ready.notify_all();
    }
}

/// Releases the producer on success, failure or unwind.
pub(super) struct Claim<'a>(&'a SignaturePreparation);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut preparing = self.0.preparing.lock().expect("signature claim mutex");
        *preparing = false;
        self.0.ready.notify_all();
    }
}
