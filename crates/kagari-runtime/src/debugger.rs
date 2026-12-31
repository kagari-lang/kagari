//! Owned control messages for one listening Runtime actor. The actor never waits
//! for space in a transport queue. A stop has a dedicated slot independent
//! of the bounded, best-effort log queue.

mod rules;
mod service;
mod sources;

use std::{
    cell::OnceCell,
    collections::VecDeque,
    mem,
    ops::Range,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::program::LocalKind;
use thiserror::Error;

use self::{
    rules::BreakpointIndex,
    service::{Exchange, Stop},
};
use crate::{
    code::{BodyRef, ProgramImage, units::Unit},
    task::ready::TaskId,
    vm::inspect::eval::{Expression, Template},
};

/// The host, never the client, selects these permissions at the idle boundary.
#[derive(Debug, Clone, Copy, Default)]
pub struct InspectPolicy {
    pub private_script_fields: bool,
    pub host_getters: bool,
}

/// A coordinate in one stop. No managed object or Host loan is retained.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InspectHandle {
    pub(crate) stop: StopId,
    pub(crate) index: usize,
}

/// Zero-based page, with at most `MAX_PAGE` entries.
#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub start: usize,
    pub count: usize,
}

pub const MAX_PAGE: usize = 128;
pub const MAX_TEXT: usize = 4096;
pub const MAX_HANDLES: usize = 4096;
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// Stable for one execution within this attachment. Compare the whole ID,
/// not just the scheduler number (which is local to an actor).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId {
    session: StopId,
    kind: ThreadKind,
}

impl ThreadId {
    pub fn kind(self) -> ThreadKind {
        self.kind
    }

    pub(crate) fn task(self, id: TaskId) -> Self {
        Self {
            kind: ThreadKind::Task(id),
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThreadKind {
    Sync(u64),
    Task(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Active,
    Cold,
    Waiting,
    Endpoint,
    Pair,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebugThread {
    pub id: ThreadId,
    pub state: ThreadState,
}

#[derive(Debug)]
pub enum InspectQuery {
    /// Active execution first, followed by the other live scheduler tasks.
    Threads(Page),
    ThreadStack {
        thread: ThreadId,
        page: Page,
    },
    /// Saved bindings and all their descendants are read-only.
    ThreadLocals {
        thread: ThreadId,
        depth: usize,
        page: Page,
    },
    Stack(Page),
    /// Evaluate without Script calls or Host getters, even on a fault stop.
    Evaluate {
        depth: usize,
        expression: String,
    },
    /// Reclaim this stop's coordinate budget. Existing handles become stale.
    ReleaseHandles,
    Locals {
        depth: usize,
        page: Page,
    },
    /// Host access is opt-in even if the host enabled getters.
    Children {
        parent: InspectHandle,
        page: Page,
        invoke_getters: bool,
    },
    SetVariable {
        target: InspectHandle,
        value: EditValue,
    },
}

#[derive(Debug)]
pub enum EditValue {
    /// Parse as the exact target scalar, without coercions.
    Scalar(String),
    /// Literal UTF-8 contents, not a Script expression.
    String(String),
    /// A live, exactly typed Script reference from this stop.
    Reference(InspectHandle),
}

#[derive(Debug)]
pub enum InspectReply {
    Threads {
        total: usize,
        threads: Vec<DebugThread>,
    },
    Evaluated(String),
    Stack {
        total: usize,
        frames: Vec<StackFrame>,
    },
    Variables {
        total: usize,
        variables: Vec<Variable>,
    },
    /// Refetch locals after replacing a reference; all handles expire, including aliases.
    Updated,
}

#[derive(Debug)]
pub struct StackFrame {
    pub activation: ActivationId,
    pub depth: usize,
    pub site: Breakpoint,
    pub epoch: u64,
    pub function: String,
    pub origin: Option<FrameOrigin>,
}

/// Exact document identity and UTF-8 byte interval for an executable site.
/// The URI is a diagnostic label, not permission to open a file.
#[derive(Debug)]
pub struct SiteSource<'a> {
    pub file: u32,
    pub uri: &'a str,
    pub fingerprint: [u8; 32],
    pub span: Range<u32>,
}

#[derive(Debug)]
pub enum FrameOrigin {
    Synthetic,
    Source {
        file: u32,
        uri: String,
        fingerprint: [u8; 32],
        span: Range<u32>,
    },
}

#[derive(Debug)]
pub struct Variable {
    pub name: String,
    pub ty: String,
    pub value: String,
    pub handle: InspectHandle,
    pub children: usize,
    pub indexed: bool,
    pub writable: bool,
    pub binding: Option<Binding>,
}

#[derive(Debug, Clone, Copy)]
pub struct Binding {
    pub kind: LocalKind,
    pub mutable: bool,
    pub lexical_depth: u32,
    pub cell: bool,
}

/// Maximum number of exact sites in a single replacement request.
pub const MAX_BREAKPOINTS: usize = 65_536;

/// Exact definition and Compact word offset, never a dispatch slot or byte offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Breakpoint {
    pub image_id: u64,
    pub body_index: u32,
    pub pc: usize,
}

/// The same live frame retains its identity across suspension and reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActivationId(u64);

/// One-based; zero is rejected when installing the rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitCondition {
    Equal(u64),
    AtLeast(u64),
    Every(u64),
}

/// One-based logical coordinates. A fingerprint restricts a request to one
/// captured revision; path-only requests follow the actor across reloads.
#[derive(Clone, Debug)]
pub struct SourceBreakpoint {
    pub path: String,
    pub fingerprint: Option<[u8; 32]>,
    pub line: u32,
    pub column: Option<u32>,
}

#[derive(Clone, Debug)]
pub enum BreakpointTarget {
    Instruction(Breakpoint),
    Source(SourceBreakpoint),
}

/// A non-owning retirement signal. It cannot select or recover a body.
#[derive(Clone)]
pub struct DebugBodyLifetime(Weak<Unit>);

impl DebugBodyLifetime {
    pub fn retired(&self) -> bool {
        self.0.strong_count() == 0
    }
}

/// A synchronous, actor-local view. Only detached coordinates and document
/// identities may be copied into a catalog, never executable storage.
pub struct DebugSites<'a>(Sites<'a>);

enum Sites<'a> {
    Adopted(&'a ProgramImage),
    Selected(&'a BodyRef),
}

/// Host-side indexing on the actor thread, outside the debugger mailbox.
/// Do not reenter the actor or wait for transport. Registration adds one
/// selected definition without changing the adopted path selection.
pub trait DebugSources: Send + 'static {
    fn adopt(&mut self, sites: DebugSites<'_>);

    fn register(
        &mut self,
        site: Breakpoint,
        sites: DebugSites<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled>;

    /// Return a word PC in this exact defining image and local body only.
    fn resolve(&self, image: u64, body: u32, source: &SourceBreakpoint) -> Option<usize>;
}

#[derive(Clone, Debug)]
pub struct BreakpointRule {
    pub target: BreakpointTarget,
    pub hit_condition: Option<HitCondition>,
    pub condition: Option<String>,
    /// A matching template emits output instead of requesting a stop.
    pub log_message: Option<String>,
}

impl BreakpointRule {
    pub fn new(site: Breakpoint) -> Self {
        Self::at(BreakpointTarget::Instruction(site))
    }

    pub fn at(target: BreakpointTarget) -> Self {
        Self {
            target,
            hit_condition: None,
            condition: None,
            log_message: None,
        }
    }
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
    StepInto(StopId),
    StepOver(StopId),
    StepOut(StopId),
    RunToCursor(StopId, Breakpoint),
    SetBreakOnTrap(bool),
    /// Replace the entire index. Unmatched coordinates never select another body.
    SetBreakpoints(Vec<Breakpoint>),
    /// Replace all sites and reset counts only if every rule parses.
    SetBreakpointRules(Vec<BreakpointRule>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Pause,
    Breakpoint,
    Step,
    RunToCursor,
    Trap,
    Diagnostic,
}

/// At most this many log messages wait for the client. Drop newest on overflow.
pub const MAX_OUTPUT_EVENTS: usize = 64;

// Charge actual Tier 1 invocations (each has its own work limit) and emitted
// bytes per dynamic occurrence, not the number of installed or filtered rules.
const MAX_HIT_EVALUATIONS: usize = 16;
const MAX_HIT_OUTPUT_BYTES: usize = 4 * MAX_TEXT;
const HIT_BUDGET: &str = "breakpoint hit budget exceeded";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugEvent {
    Output {
        site: Breakpoint,
        text: String,
    },
    Stopped {
        id: StopId,
        thread: ThreadId,
        reason: StopReason,
        site: Breakpoint,
        frame_count: usize,
        /// Evaluation diagnostic or stable runtime error code for a trap.
        diagnostic: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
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
    #[error("another inspection is pending")]
    Busy,
    #[error("inspection budget exceeded")]
    Budget,
    #[error("invalid or expired inspection handle")]
    StaleHandle,
    #[error("frame or value unavailable")]
    Unavailable,
    #[error("read-only debug storage")]
    ReadOnly,
    #[error("value does not match the exact target type")]
    TypeMismatch,
    #[error("managed storage rejected this edit")]
    Storage,
    #[error("debug evaluation failed: {0}")]
    Evaluation(String),
}

impl DebugError {
    pub(crate) fn evaluation(message: String) -> Self {
        Self::Evaluation(bounded(&message))
    }
}

fn bounded(text: &str) -> String {
    text[..text.floor_char_boundary(MAX_TEXT)].to_owned()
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
            (_, DebugCommand::Continue(id)) => inbox.proceed(id, None)?,
            (_, DebugCommand::StepInto(id)) => inbox.proceed(id, Some(Motion::Into))?,
            (_, DebugCommand::StepOver(id)) => inbox.proceed(id, Some(Motion::Over))?,
            (_, DebugCommand::StepOut(id)) => inbox.proceed(id, Some(Motion::Out))?,
            (_, DebugCommand::RunToCursor(id, site)) => {
                inbox.proceed(id, Some(Motion::Cursor(site)))?
            }
            (_, DebugCommand::SetBreakOnTrap(enabled)) => inbox.traps = enabled,
            (_, replacement) => {
                // Parsing must not hold the lock needed to detach or cancel a stop.
                let session = Arc::downgrade(&inbox.session);
                drop(inbox);
                let index = match replacement {
                    DebugCommand::SetBreakpoints(sites) => BreakpointIndex::new(sites)?,
                    DebugCommand::SetBreakpointRules(rules) => {
                        BreakpointIndex::compile(rules.into_iter())?
                    }
                    _ => unreachable!("only replacements need preparation"),
                };
                inbox = self.0.lock();
                if inbox.state == DebugState::Disabled {
                    return Err(DebugError::Closed);
                }
                if session.strong_count() == 0 {
                    return Err(DebugError::NotAttached);
                }
                inbox.replacement = Some(index);
                self.0.pending.store(true, Ordering::Release);
            }
        }
        self.0.changed.notify_all();
        Ok(())
    }

    /// Wait for a stop or output. Detach, actor destruction and close also wake receivers.
    pub fn recv(&self) -> Result<DebugEvent, DebugError> {
        let mut inbox = self.0.lock();
        let session = Arc::downgrade(&inbox.session);
        loop {
            if let Some(event) = inbox.take_event()? {
                return Ok(event);
            }
            inbox = self.0.wait(inbox);
            // Detach and reattach can both finish before this waiter relocks.
            if session.strong_count() == 0 {
                return Err(if inbox.state == DebugState::Disabled {
                    DebugError::Closed
                } else {
                    DebugError::NotAttached
                });
            }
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
    session: Arc<()>,
    first_stop: Option<StopId>,
    pause: bool,
    traps: bool,
    faulted: bool,
    step: Option<StepRequest>,
    output: VecDeque<DebugEvent>,
    replacement: Option<BreakpointIndex>,
    stopped: Option<StopId>,
    event: Option<DebugEvent>,
    request: Option<Exchange>,
    interrupt: Option<Arc<CancellationToken>>,
}

impl Mailbox {
    fn reset(&mut self, state: DebugState) {
        self.resume();
        *self = Self {
            state,
            replacement: Some(BreakpointIndex::default()),
            ..Self::default()
        };
    }

    fn proceed(&mut self, id: StopId, motion: Option<Motion>) -> Result<(), DebugError> {
        if self.stopped != Some(id) {
            return Err(DebugError::StaleStop);
        }
        if self.faulted && motion.is_some() {
            return Err(DebugError::ReadOnly);
        }
        self.step = motion.map(|motion| StepRequest {
            session: Arc::downgrade(&self.session),
            motion,
        });
        self.resume();
        Ok(())
    }

    fn resume(&mut self) {
        self.stopped = None;
        self.event = None;
        self.request = None;
        if let Some(interrupt) = self.interrupt.take() {
            // Private check-only token: it never has external wakers.
            interrupt.cancel();
        }
    }

    fn take_event(&mut self) -> Result<Option<DebugEvent>, DebugError> {
        // Once stopped no further output can arrive ahead of the stop.
        if let Some(output) = self.output.pop_front() {
            return Ok(Some(output));
        }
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

enum Motion {
    Into,
    Over,
    Out,
    Cursor(Breakpoint),
}

pub(crate) struct StepRequest {
    session: Weak<()>,
    motion: Motion,
}

/// Moves with the waiting task, never with a reusable Scratch or an OS thread.
#[derive(Default)]
pub(crate) struct DebugRun {
    frames: Vec<ActivationId>,
    step: Option<(ActivationId, StepRequest)>,
}

impl DebugRun {
    fn matches(&self, site: Breakpoint) -> Option<StopReason> {
        let (origin, request) = self.step.as_ref()?;
        let current = self.frames.last()?;
        // On this chain only ancestors predate the origin. Even a same-depth
        // sibling entered by a Host callback gets a strictly newer ID.
        match request.motion {
            Motion::Into => Some(StopReason::Step),
            Motion::Over if current <= origin => Some(StopReason::Step),
            Motion::Out if current < origin => Some(StopReason::Step),
            Motion::Cursor(target) if target == site => Some(StopReason::RunToCursor),
            _ => None,
        }
    }
}

pub(crate) struct DebugController {
    channel: Arc<Channel>,
    breakpoints: BreakpointIndex,
    sources: Option<Box<dyn DebugSources>>,
    selected: Option<(u64, u32)>,
    run: DebugRun,
    thread: OnceCell<ThreadKind>,
    policy: InspectPolicy,
}

impl DebugController {
    pub(crate) fn listen(policy: InspectPolicy) -> (Box<Self>, DebugEndpoint) {
        let channel = Arc::new(Channel::default());
        channel.lock().state = DebugState::Listening;
        let endpoint = DebugEndpoint(channel.clone());
        let controller = Box::new(Self {
            channel,
            breakpoints: BreakpointIndex::default(),
            sources: None,
            selected: None,
            run: DebugRun::default(),
            thread: OnceCell::new(),
            policy,
        });
        (controller, endpoint)
    }

    /// Decide once at an exclusive execution boundary, never on a nested call.
    pub(crate) fn active(slot: &mut Option<Box<Self>>) -> Option<&mut Self> {
        if slot.as_ref()?.channel.lock().state == DebugState::Disabled {
            *slot = None;
        }
        let controller = slot.as_deref_mut()?;
        controller.run = DebugRun::default();
        controller.thread.take();
        Some(controller)
    }

    pub(crate) fn scheduled(&mut self, id: TaskId) {
        self.thread
            .set(ThreadKind::Task(id))
            .expect("one task per dispatch");
    }

    pub(crate) fn park(&mut self) -> Box<DebugRun> {
        Box::new(mem::take(&mut self.run))
    }

    pub(crate) fn restore(&mut self, run: DebugRun) {
        self.run = run;
    }

    pub(crate) fn truncate(&mut self, count: usize) {
        self.run.frames.truncate(count);
        if count == 0 {
            self.run.step = None;
        }
    }

    pub(crate) fn sync_frames(&mut self, count: usize) -> Result<(), DebugError> {
        self.run.sync_frames(count)
    }

    pub(crate) fn published_depth(&self) -> usize {
        self.run.frames.len()
    }

    pub(crate) fn activation(&self, depth: usize) -> ActivationId {
        self.run.activation(depth)
    }
}

impl DebugRun {
    pub(crate) fn sync_frames(&mut self, count: usize) -> Result<(), DebugError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let frames = &mut self.frames;
        frames.truncate(count);
        if frames.len() < count {
            let additional = count - frames.len();
            frames
                .try_reserve(additional)
                .map_err(|_| DebugError::Budget)?;
            let first = NEXT
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                    next.checked_add(additional as u64)
                })
                .map_err(|_| DebugError::Budget)?;
            frames.extend((first..first + additional as u64).map(ActivationId));
        }
        Ok(())
    }

    pub(crate) fn activation(&self, depth: usize) -> ActivationId {
        self.frames[self.frames.len() - 1 - depth]
    }
}

impl DebugController {
    pub(crate) fn resumed(&mut self, request: Option<StepRequest>) {
        self.run.step = request.map(|request| (self.activation(0), request));
    }

    pub(crate) fn policy(&self) -> InspectPolicy {
        self.policy
    }

    #[inline]
    pub(crate) fn interested(&self) -> bool {
        self.run.step.is_some()
            || !self.breakpoints.is_empty()
            || self.channel.pending.load(Ordering::Acquire)
    }

    pub(crate) fn before_instruction(
        &mut self,
        site: Breakpoint,
        frame_count: usize,
        cancel: &CancellationToken,
        mut condition: impl FnMut(&Expression) -> Result<bool, String>,
        mut interpolate: impl FnMut(&Template) -> Result<String, String>,
    ) -> Result<Option<Stop>, Cancelled> {
        let channel = &self.channel;
        if !channel.pending.load(Ordering::Acquire) {
            self.breakpoints.bind(site, self.sources.as_deref());
            if self.run.matches(site).is_none() && !self.breakpoints.contains(site) {
                return Ok(None);
            }
        }
        let mut inbox = channel.lock();
        if let Some(index) = inbox.replacement.take() {
            self.breakpoints = index;
        }
        channel.pending.store(false, Ordering::Release);
        if self
            .run
            .step
            .as_ref()
            .is_some_and(|(_, step)| step.session.strong_count() == 0)
        {
            self.run.step = None;
        }
        cancel.check()?;
        if inbox.state != DebugState::Attached {
            return Ok(None);
        }
        let session = Arc::downgrade(&inbox.session);
        let mut reason = mem::take(&mut inbox.pause).then_some(StopReason::Pause);
        drop(inbox);
        // A replacement can arrive on the first word of an already selected body.
        self.breakpoints.bind(site, self.sources.as_deref());
        let current = || -> Result<bool, Cancelled> {
            let attached = session.strong_count() != 0;
            cancel.check()?;
            Ok(attached)
        };
        let mut evaluations = 0;
        let mut output_bytes = 0;
        let mut diagnostic = None;
        for (expr, template) in self.breakpoints.hits(site) {
            if !current()? {
                return Ok(None);
            }
            if let Some(expr) = expr {
                if evaluations == MAX_HIT_EVALUATIONS {
                    diagnostic.get_or_insert_with(|| HIT_BUDGET.into());
                    break;
                }
                evaluations += 1;
                let result = condition(expr);
                if !current()? {
                    return Ok(None);
                }
                match result {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(message) => {
                        diagnostic.get_or_insert_with(|| bounded(&message));
                        continue;
                    }
                }
            }
            let Some(template) = template else {
                reason.get_or_insert(StopReason::Breakpoint);
                continue;
            };
            if evaluations == MAX_HIT_EVALUATIONS {
                diagnostic.get_or_insert_with(|| HIT_BUDGET.into());
                break;
            }
            evaluations += 1;
            let result = interpolate(template);
            let mut inbox = channel.lock();
            if !current()? {
                return Ok(None);
            }
            match result {
                Ok(text) => {
                    let text = bounded(&text);
                    if text.len() > MAX_HIT_OUTPUT_BYTES - output_bytes {
                        diagnostic.get_or_insert_with(|| HIT_BUDGET.into());
                        break;
                    }
                    output_bytes += text.len();
                    if inbox.output.len() < MAX_OUTPUT_EVENTS {
                        inbox.output.push_back(DebugEvent::Output { site, text });
                        channel.changed.notify_all();
                    }
                }
                Err(message) => {
                    diagnostic.get_or_insert_with(|| bounded(&message));
                }
            }
        }
        cancel.check()?;
        if diagnostic.is_some() {
            reason = Some(StopReason::Diagnostic);
        }
        let Some(reason) = reason.or_else(|| self.run.matches(site)) else {
            return Ok(None);
        };
        let mut inbox = channel.lock();
        if !current()? {
            return Ok(None);
        }
        Ok(self.stop(&mut inbox, site, frame_count, reason, diagnostic))
    }

    pub(crate) fn trap(&self, site: Breakpoint, code: &'static str) -> Option<Stop> {
        let mut inbox = self.channel.lock();
        if !inbox.traps {
            return None;
        }
        self.stop(
            &mut inbox,
            site,
            self.published_depth(),
            StopReason::Trap,
            Some(code.to_owned()),
        )
    }

    fn stop(
        &self,
        inbox: &mut Mailbox,
        site: Breakpoint,
        frame_count: usize,
        reason: StopReason,
        diagnostic: Option<String>,
    ) -> Option<Stop> {
        let channel = &self.channel;
        static NEXT_STOP: AtomicU64 = AtomicU64::new(1);
        let Ok(next) =
            NEXT_STOP.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        else {
            // Never recycle an identifier, even across replacement endpoints.
            inbox.reset(DebugState::Disabled);
            channel.changed.notify_all();
            return None;
        };
        let id = StopId(next);
        // Reuse globally unique stop numbers for the attachment and for the
        // first observed stop of a synchronous execution, including reentry.
        let thread = ThreadId {
            session: *inbox.first_stop.get_or_insert(id),
            kind: *self.thread.get_or_init(|| ThreadKind::Sync(next)),
        };
        let stop = Stop::new(id, thread, channel.clone(), self.policy);
        inbox.interrupt = Some(stop.interrupt.clone());
        inbox.stopped = Some(id);
        inbox.faulted = reason == StopReason::Trap;
        inbox.event = Some(DebugEvent::Stopped {
            id,
            thread,
            reason,
            site,
            frame_count,
            diagnostic,
        });
        channel.changed.notify_all();
        Some(stop)
    }
}

impl Drop for DebugController {
    fn drop(&mut self) {
        // A short-lived actor may finish before the client reads its last log.
        let mut inbox = self.channel.lock();
        let output = mem::take(&mut inbox.output);
        let session = inbox.session.clone();
        inbox.reset(DebugState::Disabled);
        inbox.session = session;
        inbox.output = output;
        self.channel.changed.notify_all();
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use super::*;

    const SITE: Breakpoint = Breakpoint {
        image_id: 1,
        body_index: 0,
        pc: 2,
    };

    #[test]
    fn receiver_cannot_consume_a_reattached_sessions_output() {
        let (_controller, endpoint) = DebugController::listen(InspectPolicy::default());
        endpoint.send(DebugCommand::Attach).unwrap();
        let output = DebugEvent::Output {
            site: SITE,
            text: "new session".into(),
        };
        thread::scope(|scope| {
            let old = scope.spawn(|| endpoint.recv());
            let start = Instant::now();
            loop {
                let mut inbox = endpoint.0.lock();
                // With no rules or step this weak reference can only belong to
                // recv. Hold the lock through both transitions and publication.
                if Arc::weak_count(&inbox.session) != 0 {
                    inbox.reset(DebugState::Listening);
                    inbox.state = DebugState::Attached;
                    inbox.output.push_back(output.clone());
                    endpoint.0.changed.notify_all();
                    break;
                }
                drop(inbox);
                if start.elapsed() > Duration::from_secs(5) {
                    endpoint.close();
                    panic!("receiver did not bind its session");
                }
                thread::yield_now();
            }
            assert_eq!(old.join().unwrap(), Err(DebugError::NotAttached));
        });
        assert_eq!(endpoint.try_recv(), Ok(Some(output)));
    }

    fn installed(rules: Vec<BreakpointRule>) -> (Box<DebugController>, DebugEndpoint) {
        let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint
            .send(DebugCommand::SetBreakpointRules(rules))
            .unwrap();
        controller.sync_frames(1).unwrap();
        (controller, endpoint)
    }

    #[test]
    fn one_visit_charges_only_evaluated_actions_but_counts_every_rule() {
        let mut first = BreakpointRule::new(SITE);
        first.hit_condition = Some(HitCondition::Equal(1));
        first.condition = Some("true".into());
        first.log_message = Some("log".into());
        let mut second = first.clone();
        second.hit_condition = Some(HitCondition::Equal(2));
        let mut rules = vec![second.clone(); MAX_HIT_EVALUATIONS];
        rules.extend(vec![first; MAX_HIT_EVALUATIONS]);
        rules.push(second);
        let (mut controller, endpoint) = installed(rules);
        let cancel = CancellationToken::default();
        let mut calls = 0;
        let stop = controller
            .before_instruction(
                SITE,
                1,
                &cancel,
                |_| {
                    calls += 1;
                    Ok(calls == MAX_HIT_EVALUATIONS)
                },
                |_| panic!("log exceeded the shared condition and interpolation limit"),
            )
            .unwrap()
            .unwrap();
        assert_eq!(calls, MAX_HIT_EVALUATIONS);
        assert!(matches!(endpoint.try_recv(), Ok(Some(DebugEvent::Stopped {
            reason: StopReason::Diagnostic, diagnostic: Some(message), ..
        })) if message == HIT_BUDGET));
        endpoint.send(DebugCommand::Continue(stop.id)).unwrap();
        // The trailing rule must also have counted the first visit. Otherwise
        // just the leading 16 false conditions would run, with no diagnostic.
        let next = controller
            .before_instruction(SITE, 1, &cancel, |_| Ok(false), |_| unreachable!())
            .unwrap()
            .unwrap();
        assert!(matches!(endpoint.try_recv(), Ok(Some(DebugEvent::Stopped {
            id, reason: StopReason::Diagnostic, diagnostic: Some(message), ..
        })) if id == next.id && message == HIT_BUDGET));
    }

    #[test]
    fn log_bytes_are_bounded_per_visit_even_when_the_queue_has_space() {
        let mut log = BreakpointRule::new(SITE);
        log.log_message = Some("{value}".into());
        let allowed = MAX_HIT_OUTPUT_BYTES / MAX_TEXT;
        let (mut controller, endpoint) = installed(vec![log; allowed + 1]);
        let cancel = CancellationToken::default();
        let text = "x".repeat(MAX_TEXT);
        let stop = controller
            .before_instruction(SITE, 1, &cancel, |_| unreachable!(), |_| Ok(text.clone()))
            .unwrap()
            .unwrap();
        for _ in 0..allowed {
            assert_eq!(
                endpoint.try_recv(),
                Ok(Some(DebugEvent::Output {
                    site: SITE,
                    text: text.clone()
                }))
            );
        }
        assert!(matches!(endpoint.try_recv(), Ok(Some(DebugEvent::Stopped {
            id, reason: StopReason::Diagnostic, diagnostic: Some(message), ..
        })) if id == stop.id && message == HIT_BUDGET));
        assert_eq!(endpoint.try_recv(), Ok(None));
    }

    #[test]
    fn cancellation_wins_over_false_errors_output_and_session_loss() {
        for detach in [false, true] {
            for result in [
                Some(Ok(false)),
                Some(Ok(true)),
                Some(Err("condition")),
                None,
            ] {
                for log_error in [false, true] {
                    let mut rule = BreakpointRule::new(SITE);
                    rule.condition = Some("true".into());
                    rule.log_message = Some("log".into());
                    let (mut controller, endpoint) = installed(vec![rule]);
                    let cancel = CancellationToken::default();
                    let interrupt = || {
                        cancel.cancel();
                        if detach {
                            endpoint.send(DebugCommand::Detach).unwrap();
                            endpoint.send(DebugCommand::Attach).unwrap();
                        }
                    };
                    let outcome = controller.before_instruction(
                        SITE,
                        1,
                        &cancel,
                        |_| {
                            if let Some(result) = result {
                                interrupt();
                                return result.map_err(String::from);
                            }
                            Ok(true)
                        },
                        |_| {
                            assert!(result.is_none(), "interpolated after cancellation");
                            interrupt();
                            if log_error {
                                Err("log".into())
                            } else {
                                Ok("output".into())
                            }
                        },
                    );
                    assert!(matches!(outcome, Err(Cancelled)));
                    assert_eq!(endpoint.try_recv(), Ok(None));
                }
            }
        }
    }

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
    fn invalidate_in_flight_query_without_waiting_for_a_callback() {
        for cancel_drive in [true, false] {
            let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
            let endpoint = Arc::new(endpoint);
            endpoint.send(DebugCommand::Attach).unwrap();
            endpoint.send(DebugCommand::Pause).unwrap();
            let cancel = CancellationToken::default();
            let site = Breakpoint {
                image_id: 7,
                body_index: 1,
                pc: 0,
            };
            let stop = controller
                .before_instruction(site, 1, &cancel, |_| unreachable!(), |_| unreachable!())
                .unwrap()
                .unwrap();
            let id = stop.id;
            let (started, entered) = mpsc::channel();
            let (finish, pending) = mpsc::channel();
            let token = cancel.clone();
            let actor = thread::spawn(move || {
                stop.serve(
                    &token,
                    &mut (),
                    |_, _| {
                        started.send(()).unwrap();
                        pending.recv().unwrap();
                        Ok(())
                    },
                    |_, ()| panic!("invalidated request reached commit"),
                )
            });
            let client = endpoint.clone();
            let request = thread::spawn(move || client.inspect(id, InspectQuery::ReleaseHandles));
            entered.recv().unwrap();
            assert_eq!(
                endpoint
                    .inspect(id, InspectQuery::ReleaseHandles)
                    .unwrap_err(),
                DebugError::Busy
            );
            if cancel_drive {
                cancel.cancel();
            } else {
                endpoint.close();
            }
            assert_eq!(request.join().unwrap().unwrap_err(), DebugError::StaleStop);
            finish.send(()).unwrap();
            assert_eq!(actor.join().unwrap().is_err(), cancel_drive);
        }
    }

    #[test]
    fn saturated_log_queue_does_not_lose_the_stop_or_block_detach() {
        let site = Breakpoint {
            image_id: 1,
            body_index: 0,
            pc: 2,
        };
        let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
        endpoint.send(DebugCommand::Attach).unwrap();
        let mut log = BreakpointRule::new(site);
        log.log_message = Some("log".into());
        endpoint
            .send(DebugCommand::SetBreakpointRules(vec![log]))
            .unwrap();
        let token = CancellationToken::default();
        let message = "界".repeat(MAX_TEXT);
        for _ in 0..=MAX_OUTPUT_EVENTS {
            assert!(
                controller
                    .before_instruction(
                        site,
                        1,
                        &token,
                        |_| unreachable!(),
                        |_| Ok(message.clone())
                    )
                    .unwrap()
                    .is_none()
            );
        }
        endpoint.send(DebugCommand::Pause).unwrap();
        let stop = controller
            .before_instruction(site, 1, &token, |_| unreachable!(), |_| Ok(message.clone()))
            .unwrap()
            .unwrap();
        let mut inbox = endpoint.0.lock();
        assert_eq!(inbox.output.len(), MAX_OUTPUT_EVENTS);
        assert!(matches!(inbox.event, Some(DebugEvent::Stopped { id, .. }) if id == stop.id));
        let Some(DebugEvent::Output { text, .. }) = inbox.take_event().unwrap() else {
            panic!()
        };
        assert_eq!(text, message[..message.floor_char_boundary(MAX_TEXT)]);
        drop(inbox);
        endpoint.send(DebugCommand::Detach).unwrap();
        endpoint.send(DebugCommand::Attach).unwrap();
        assert_eq!(endpoint.try_recv(), Ok(None));
    }

    #[test]
    fn disconnect_releases_a_stop_with_a_full_event_slot() {
        for close in [false, true] {
            let (mut controller, endpoint) = DebugController::listen(InspectPolicy::default());
            endpoint.send(DebugCommand::Attach).unwrap();
            endpoint.send(DebugCommand::Pause).unwrap();
            let site = Breakpoint {
                image_id: 1,
                body_index: 2,
                pc: 3,
            };
            thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    let cancel = CancellationToken::default();
                    let stop = controller
                        .before_instruction(
                            site,
                            1,
                            &cancel,
                            |_| unreachable!(),
                            |_| unreachable!(),
                        )
                        .unwrap()
                        .unwrap();
                    stop.serve(
                        &cancel,
                        &mut (),
                        |_, _| unreachable!(),
                        |_, ()| unreachable!(),
                    )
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
