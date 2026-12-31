//! Owned control messages for one listening Runtime actor. The actor never waits
//! for space in a transport queue. A stop occupies the single event slot until
//! received or invalidated; control changes take effect independently of it.

use std::{
    mem,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Wake, Waker},
};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use thiserror::Error;

/// Maximum number of exact sites in a single replacement request.
pub const MAX_BREAKPOINTS: usize = 65_536;

/// Exact definition and Compact word offset, never a dispatch slot or byte offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Breakpoint {
    pub image_id: u64,
    pub body_index: u32,
    pub pc: usize,
}

/// Unique across actors and attachments. Only the current stop accepts Continue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StopId(u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DebugState {
    #[default]
    Disabled,
    Listening,
    Attached,
}

#[derive(Debug)]
pub enum DebugCommand {
    Attach,
    /// Forget all client state and resume in Listening mode.
    Detach,
    Pause,
    Continue(StopId),
    /// Replace the entire index. Unmatched coordinates never select another body.
    SetBreakpoints(Vec<Breakpoint>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Pause,
    Breakpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugEvent {
    Stopped {
        id: StopId,
        reason: StopReason,
        site: Breakpoint,
        frame_count: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DebugError {
    #[error("debug endpoint closed")]
    Closed,
    #[error("no debugger attached")]
    NotAttached,
    #[error("another debugger is already attached")]
    AlreadyAttached,
    #[error("stop is no longer active")]
    StaleStop,
    #[error("breakpoint request exceeds the endpoint budget")]
    TooManyBreakpoints,
}

/// Share with `Arc` if command and event handling use different threads.
/// Dropping the last owner closes the endpoint and releases any stop.
#[must_use]
pub struct DebugEndpoint(Arc<Channel>);

impl DebugEndpoint {
    pub fn state(&self) -> DebugState {
        self.0.lock().state
    }

    /// Commands never wait for the actor. Repeated pauses coalesce, and only
    /// the latest breakpoint replacement needs to cross the actor boundary.
    pub fn send(&self, command: DebugCommand) -> Result<(), DebugError> {
        let mut inbox = self.0.lock();
        match (inbox.state, command) {
            (DebugState::Disabled, _) => return Err(DebugError::Closed),
            (DebugState::Listening, DebugCommand::Attach) => inbox.state = DebugState::Attached,
            (DebugState::Listening, _) => return Err(DebugError::NotAttached),
            (_, DebugCommand::Attach) => return Err(DebugError::AlreadyAttached),
            (_, DebugCommand::Detach) => {
                inbox.reset(DebugState::Listening);
                self.0.pending.store(true, Ordering::Release);
            }
            (_, DebugCommand::Pause) => {
                if inbox.stopped.is_none() {
                    inbox.pause = true;
                    self.0.pending.store(true, Ordering::Release);
                }
            }
            (_, DebugCommand::Continue(id)) => {
                if inbox.stopped != Some(id) {
                    return Err(DebugError::StaleStop);
                }
                inbox.resume();
            }
            (_, DebugCommand::SetBreakpoints(sites)) => {
                inbox.replacement = Some(BreakpointIndex::new(sites)?);
                self.0.pending.store(true, Ordering::Release);
            }
        }
        self.0.changed.notify_all();
        Ok(())
    }

    /// Wait for a stop. Detach, actor destruction and close also wake receivers.
    pub fn recv(&self) -> Result<DebugEvent, DebugError> {
        let mut inbox = self.0.lock();
        loop {
            if let Some(event) = inbox.take_event()? {
                return Ok(event);
            }
            inbox = self.0.wait(inbox);
        }
    }

    pub fn try_recv(&self) -> Result<Option<DebugEvent>, DebugError> {
        self.0.lock().take_event()
    }

    /// Permanently disconnect this endpoint. The current stack stays interpreted.
    pub fn close(&self) {
        self.0.close();
    }
}

impl Drop for DebugEndpoint {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Default)]
struct Mailbox {
    state: DebugState,
    pause: bool,
    replacement: Option<BreakpointIndex>,
    stopped: Option<StopId>,
    event: Option<DebugEvent>,
}

impl Mailbox {
    fn reset(&mut self, state: DebugState) {
        *self = Self {
            state,
            replacement: Some(BreakpointIndex::default()),
            ..Self::default()
        };
    }

    fn resume(&mut self) {
        self.stopped = None;
        self.event = None;
    }

    fn take_event(&mut self) -> Result<Option<DebugEvent>, DebugError> {
        match self.state {
            DebugState::Disabled => Err(DebugError::Closed),
            DebugState::Listening => Err(DebugError::NotAttached),
            DebugState::Attached => Ok(self.event.take()),
        }
    }
}

#[derive(Default)]
struct Channel {
    pending: AtomicBool,
    inbox: Mutex<Mailbox>,
    changed: Condvar,
}

impl Channel {
    fn lock(&self) -> MutexGuard<'_, Mailbox> {
        self.inbox.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, Mailbox>) -> MutexGuard<'a, Mailbox> {
        self.changed.wait(guard).unwrap_or_else(|e| e.into_inner())
    }

    fn close(&self) {
        let mut inbox = self.lock();
        inbox.reset(DebugState::Disabled);
        self.pending.store(true, Ordering::Release);
        self.changed.notify_all();
    }
}

impl Wake for Channel {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        // Synchronize with the stop's check-to-sleep transition. Cancellation
        // itself is the predicate, so a wake needs no message or queue space.
        let _guard = self.lock();
        self.changed.notify_all();
    }
}

/// Ordered by (image, local body, word). No storage for unselected bodies or
/// gaps in the PC space, and no leases on retired images.
#[derive(Default)]
struct BreakpointIndex(Box<[Breakpoint]>);

impl BreakpointIndex {
    fn new(mut sites: Vec<Breakpoint>) -> Result<Self, DebugError> {
        if sites.len() > MAX_BREAKPOINTS {
            return Err(DebugError::TooManyBreakpoints);
        }
        sites.sort_unstable();
        sites.dedup();
        Ok(Self(sites.into_boxed_slice()))
    }

    fn contains(&self, site: Breakpoint) -> bool {
        self.0.binary_search(&site).is_ok()
    }
}

pub(crate) struct DebugController {
    channel: Arc<Channel>,
    breakpoints: BreakpointIndex,
}

impl DebugController {
    pub(crate) fn listen() -> (Box<Self>, DebugEndpoint) {
        let channel = Arc::new(Channel::default());
        channel.lock().state = DebugState::Listening;
        let endpoint = DebugEndpoint(channel.clone());
        let controller = Box::new(Self {
            channel,
            breakpoints: BreakpointIndex::default(),
        });
        (controller, endpoint)
    }

    /// Decide once at an exclusive execution boundary, never on a nested call.
    pub(crate) fn active(slot: &mut Option<Box<Self>>) -> Option<&mut Self> {
        if slot.as_ref()?.channel.lock().state == DebugState::Disabled {
            *slot = None;
        }
        slot.as_deref_mut()
    }

    #[inline]
    pub(crate) fn interested(&self) -> bool {
        !self.breakpoints.0.is_empty() || self.channel.pending.load(Ordering::Acquire)
    }

    pub(crate) fn before_instruction(
        &mut self,
        site: Breakpoint,
        frame_count: usize,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let channel = &self.channel;
        if !channel.pending.load(Ordering::Acquire) && !self.breakpoints.contains(site) {
            return Ok(());
        }
        let mut inbox = channel.lock();
        if let Some(index) = inbox.replacement.take() {
            self.breakpoints = index;
        }
        channel.pending.store(false, Ordering::Release);
        let reason = if mem::take(&mut inbox.pause) {
            StopReason::Pause
        } else if self.breakpoints.contains(site) {
            StopReason::Breakpoint
        } else {
            return Ok(());
        };
        cancel.check()?;
        static NEXT_STOP: AtomicU64 = AtomicU64::new(1);
        let Ok(next) =
            NEXT_STOP.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        else {
            // Never recycle an identifier, even across replacement endpoints.
            self.breakpoints = BreakpointIndex::default();
            inbox.reset(DebugState::Disabled);
            channel.changed.notify_all();
            return Ok(());
        };
        let id = StopId(next);
        inbox.stopped = Some(id);
        inbox.event = Some(DebugEvent::Stopped {
            id,
            reason,
            site,
            frame_count,
        });
        channel.changed.notify_all();
        drop(inbox);
        channel.stop_loop(id, cancel)
    }
}

impl Channel {
    fn stop_loop(
        self: &Arc<Self>,
        id: StopId,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        // subscribe may wake synchronously. Register outside the mailbox lock,
        // then recheck both predicates before sleeping, including early Continue.
        let _subscription = cancel.subscribe(Waker::from(self.clone()));
        let mut inbox = self.lock();
        while inbox.stopped == Some(id) && cancel.check().is_ok() {
            inbox = self.wait(inbox);
        }
        inbox.resume();
        cancel.check()
    }
}

impl Drop for DebugController {
    fn drop(&mut self) {
        self.channel.close();
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn sparse_index_never_matches_another_definition_or_word() {
        let site = Breakpoint {
            image_id: 7,
            body_index: 2,
            pc: 13,
        };
        let index = BreakpointIndex::new(vec![site, site]).unwrap();
        assert!(index.contains(site));
        assert!(!index.contains(Breakpoint {
            image_id: 8,
            ..site
        }));
        assert!(!index.contains(Breakpoint {
            body_index: 3,
            ..site
        }));
        assert!(!index.contains(Breakpoint { pc: 12, ..site }));
        assert!(matches!(
            BreakpointIndex::new(vec![site; MAX_BREAKPOINTS + 1]),
            Err(DebugError::TooManyBreakpoints)
        ));
    }

    #[test]
    fn disconnect_releases_a_stop_with_a_full_event_slot() {
        for close in [false, true] {
            let (mut controller, endpoint) = DebugController::listen();
            endpoint.send(DebugCommand::Attach).unwrap();
            endpoint.send(DebugCommand::Pause).unwrap();
            let site = Breakpoint {
                image_id: 1,
                body_index: 2,
                pc: 3,
            };
            thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    controller
                        .before_instruction(site, 1, &CancellationToken::default())
                        .unwrap();
                });
                let mut inbox = endpoint.0.lock();
                while inbox.event.is_none() {
                    inbox = endpoint.0.wait(inbox);
                }
                let id = inbox.stopped.unwrap();
                drop(inbox);
                if close {
                    endpoint.close();
                    assert_eq!(endpoint.try_recv(), Err(DebugError::Closed));
                } else {
                    endpoint.send(DebugCommand::Detach).unwrap();
                    endpoint.send(DebugCommand::Attach).unwrap();
                    assert_eq!(endpoint.try_recv(), Ok(None));
                    assert_eq!(
                        endpoint.send(DebugCommand::Continue(id)),
                        Err(DebugError::StaleStop)
                    );
                }
                worker.join().unwrap();
            });
        }
    }
}
