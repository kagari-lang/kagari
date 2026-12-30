//! Proposal 10: finite protocol checks, not a runtime or a timing benchmark.
//! rustc --edition 2024 --test -D warnings benchmarks/tools/scheduler_turn.rs -o target/scheduler_turn_tests.exe
//! target/scheduler_turn_tests.exe --nocapture

use std::{
    collections::VecDeque,
    mem,
    num::NonZeroUsize,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Wake, Waker},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    // Actor: the first read already found a pending shared producer.
    Register,
    Park,
    Check,
    Arm,
    Disarm,
    Retire,
    Reuse,
    // Producer: the reply is stored before Signal. Delivery can lag the lock.
    Signal,
    Deliver,
    // Setting the token need not deliver a ticket (running Script self-cancel).
    CancelRequest,
    CancelWake,
    PeerWake,
}

const ACTOR: &[Event] = &[
    Event::Register,
    Event::Park,
    Event::Check,
    Event::Arm,
    Event::Disarm,
    Event::Retire,
    Event::Reuse,
];

fn interleave(streams: [&[Event]; 4], path: &mut Vec<Event>, visit: &mut impl FnMut(&[Event])) {
    let mut leaf = true;
    for (i, stream) in streams.iter().enumerate() {
        if let Some((&event, rest)) = stream.split_first() {
            leaf = false;
            let mut next = streams;
            next[i] = rest;
            path.push(event);
            interleave(next, path, visit);
            path.pop();
        }
    }
    if leaf {
        visit(path);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ticket {
    Old,
    Peer,
    New,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    Candidate,
    ForgetLatch,
    SkipWaitCheck,
    LoseRunningWake,
    EnqueueWhileRunning,
    Duplicate,
    BlindArm,
    LeakedHint,
    BareSlot,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Visible {
    fifo: VecDeque<Ticket>,
    armed: bool,
    hints: usize,
}

#[derive(Default)]
enum State {
    #[default]
    Running,
    Notified,
    Idle,
    Queued,
    Retired,
}

#[derive(Default)]
struct Queue {
    visible: Visible,
    state: State,
    replacement: bool,
    registered: bool,
    signalled: bool,
    in_flight: bool,
    cancelled: bool,
    saw_waiting: bool,
}

impl Queue {
    fn enqueue(&mut self, ticket: Ticket) {
        self.visible.fifo.push_back(ticket);
        if mem::take(&mut self.visible.armed) {
            self.visible.hints += 1;
        }
    }

    fn wake_old(&mut self, rule: Rule) {
        if self.replacement && rule != Rule::BareSlot {
            return;
        }
        match self.state {
            State::Running if rule == Rule::LoseRunningWake => {}
            State::Running if rule == Rule::EnqueueWhileRunning => self.enqueue(Ticket::Old),
            State::Running => self.state = State::Notified,
            State::Queued if rule == Rule::Duplicate => self.enqueue(Ticket::Old),
            State::Idle => {
                self.state = State::Queued;
                self.enqueue(if self.replacement {
                    Ticket::New
                } else {
                    Ticket::Old
                });
            }
            State::Notified | State::Queued | State::Retired => {}
        }
    }

    fn step(&mut self, event: Event, rule: Rule) {
        match event {
            Event::Register => {
                if self.signalled && rule != Rule::ForgetLatch {
                    self.wake_old(rule);
                } else {
                    self.registered = true;
                }
            }
            Event::Signal => {
                self.signalled = true;
                self.in_flight = mem::take(&mut self.registered);
            }
            Event::Deliver => {
                if self.in_flight {
                    self.wake_old(rule);
                }
            }
            Event::CancelRequest => {
                if !self.replacement && !matches!(self.state, State::Retired) {
                    self.cancelled = true;
                }
            }
            Event::CancelWake => {
                if self.cancelled {
                    self.wake_old(rule);
                }
            }
            Event::PeerWake => self.enqueue(Ticket::Peer),
            Event::Park => {
                // Lifecycle check on a successfully prepared wait, not an
                // automatic execution poll. Queue cleanup, never run it inline.
                if self.cancelled && rule != Rule::SkipWaitCheck {
                    self.wake_old(rule);
                }
                self.state = match self.state {
                    State::Running => State::Idle,
                    State::Notified => {
                        self.enqueue(Ticket::Old);
                        State::Queued
                    }
                    _ => unreachable!(),
                };
            }
            Event::Check => self.saw_waiting = self.visible.fifo.is_empty(),
            Event::Arm => {
                if self.saw_waiting {
                    if self.visible.fifo.is_empty() || rule == Rule::BlindArm {
                        self.visible.armed = true;
                    } else {
                        self.visible.hints += 1;
                    }
                }
            }
            Event::Disarm => {
                if rule != Rule::LeakedHint {
                    self.visible.armed = false;
                }
            }
            Event::Retire => {
                self.registered = false;
                self.state = State::Retired;
                self.visible.fifo.retain(|&ticket| ticket != Ticket::Old);
            }
            Event::Reuse => {
                // Drain any earlier peer, then admit and park a fresh occupant.
                // This reuses storage, never the logical identity or registration.
                if self.visible.fifo.front() == Some(&Ticket::Peer) {
                    self.visible.fifo.pop_front();
                }
                self.replacement = true;
                self.state = State::Idle;
            }
        }
    }
}

// Independent history oracle: derive release times, FIFO order and the single
// sleep interval directly from positions. No queue transitions or ticket bits.
fn expected(prefix: &[Event]) -> Visible {
    let end = prefix.len();
    let at = |event| prefix.iter().position(|&e| e == event).unwrap_or(end);
    let reply = if at(Event::Signal) < at(Event::Register) {
        at(Event::Register)
    } else {
        at(Event::Deliver)
    };
    let cancel = if at(Event::CancelRequest) < at(Event::Park) {
        at(Event::Park)
    } else {
        at(Event::CancelWake)
    };
    let old = at(Event::Park).max(reply.min(cancel));
    let peer = at(Event::PeerWake);
    let first = old.min(peer);
    let sleeping = at(Event::Check) < first && at(Event::Arm) < end;
    let mut releases = [(old, Ticket::Old), (peer, Ticket::Peer)];
    releases.sort_unstable_by_key(|&(time, _)| time);
    let fifo = releases
        .into_iter()
        .filter_map(|(time, ticket)| {
            let live = match ticket {
                Ticket::Old => at(Event::Retire) == end,
                Ticket::Peer => at(Event::Reuse) == end || peer > at(Event::Reuse),
                Ticket::New => unreachable!(),
            };
            (live && time < end).then_some(ticket)
        })
        .collect();
    Visible {
        fifo,
        armed: sleeping && first == end && at(Event::Disarm) == end,
        hints: usize::from(sleeping && first < at(Event::Disarm)),
    }
}

#[test]
fn every_wake_prefix_matches_history_and_each_mutant_has_a_witness() {
    let rules = [
        Rule::Candidate,
        Rule::ForgetLatch,
        Rule::SkipWaitCheck,
        Rule::LoseRunningWake,
        Rule::EnqueueWhileRunning,
        Rule::Duplicate,
        Rule::BlindArm,
        Rule::LeakedHint,
        Rule::BareSlot,
    ];
    let mut failures = rules.map(|_| 0);
    let mut schedules = 0;
    interleave(
        [
            ACTOR,
            &[Event::Signal, Event::Deliver],
            &[Event::CancelRequest, Event::CancelWake],
            &[Event::PeerWake],
        ],
        &mut Vec::new(),
        &mut |path| {
            schedules += 1;
            let mut queues = rules.map(|_| Queue::default());
            let mut failed = rules.map(|_| false);
            for (i, &event) in path.iter().enumerate() {
                let prefix = &path[..=i];
                let oracle = expected(prefix);
                for (k, rule) in rules.into_iter().enumerate() {
                    if failed[k] {
                        continue;
                    }
                    queues[k].step(event, rule);
                    if queues[k].visible != oracle {
                        assert_ne!(
                            rule,
                            Rule::Candidate,
                            "{prefix:?}: {:?} != {oracle:?}",
                            queues[k].visible
                        );
                        failed[k] = true;
                        failures[k] += 1;
                    }
                }
            }
        },
    );
    assert_eq!(schedules, 23760); // 12! / (7! 2! 2!)
    for (rule, missed) in rules.into_iter().zip(failures) {
        println!("{rule:?}: {missed}/{schedules} schedules diverged");
        assert_eq!(missed == 0, rule == Rule::Candidate, "{rule:?}");
    }
}

#[test]
fn self_cancel_without_ticket_delivery_needs_a_lifecycle_check() {
    // Running owner absent from the map; no producer reply, watchdog or peer.
    for (auto_polls, rule, stranded) in [
        (false, Rule::SkipWaitCheck, true),
        (true, Rule::SkipWaitCheck, false),
        (false, Rule::Candidate, false),
        (true, Rule::Candidate, false),
    ] {
        let mut queue = Queue::default();
        queue.step(Event::CancelRequest, rule);
        if !(auto_polls && queue.cancelled) {
            queue.step(Event::Register, rule);
            queue.step(Event::Park, rule);
            queue.step(Event::Check, rule);
            assert_eq!(queue.saw_waiting, stranded);
            if stranded {
                assert!(queue.registered && matches!(queue.state, State::Idle));
                continue;
            }
            assert_eq!(queue.visible.fifo.pop_front(), Some(Ticket::Old));
            assert!(queue.cancelled); // Next dispatch retires before consuming any reply.
        }
        queue.step(Event::Retire, rule);
        assert!(!queue.registered && queue.visible.fifo.is_empty());
    }
}

#[test]
fn a_post_commit_request_still_needs_delivery() {
    let mut queue = Queue::default();
    for event in [
        Event::Register,
        Event::Park,
        Event::Check,
        Event::Arm,
        Event::CancelRequest,
    ] {
        queue.step(event, Rule::Candidate);
    }
    assert!(queue.cancelled && queue.visible.armed && queue.visible.fifo.is_empty());
    queue.step(Event::CancelWake, Rule::Candidate);
    assert_eq!(queue.visible.fifo, [Ticket::Old]);
    assert_eq!(queue.visible.hints, 1);
    assert!(!queue.visible.armed);
}

// Use real unwinds without changing the process-wide panic hook. These model
// recoverable failures only, never a second panic during active unwinding.
struct Payload(Arc<AtomicUsize>);

impl Drop for Payload {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
        resume_unwind(Box::new("payload drop"));
    }
}

struct BrokenHint {
    on_drop: bool,
    disposals: Arc<AtomicUsize>,
}

impl BrokenHint {
    fn waker(on_drop: bool, disposals: &Arc<AtomicUsize>) -> Waker {
        Waker::from(Arc::new(Self {
            on_drop,
            disposals: disposals.clone(),
        }))
    }

    fn fail(&self) -> ! {
        resume_unwind(Box::new(Payload(self.disposals.clone())))
    }
}

impl Wake for BrokenHint {
    fn wake(self: Arc<Self>) {
        if !self.on_drop {
            self.fail();
        }
    }
}

impl Drop for BrokenHint {
    fn drop(&mut self) {
        if self.on_drop {
            self.fail();
        }
    }
}

fn contain(action: impl FnOnce()) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(action)) {
        // As in task::discard_panic, a secondary arbitrary payload cannot
        // safely be dropped recursively. Strings have non-panicking drop.
        if let Err(nested) = catch_unwind(AssertUnwindSafe(|| drop(payload)))
            && !nested.is::<&'static str>()
            && !nested.is::<String>()
        {
            mem::forget(nested);
        }
    }
}

#[test]
fn catching_only_wake_can_interrupt_fanout_during_payload_disposal() {
    for protected in [false, true] {
        let disposals = Arc::new(AtomicUsize::new(0));
        let mut host = Some(BrokenHint::waker(false, &disposals));
        let mut queued = Vec::new();
        let delivery = catch_unwind(AssertUnwindSafe(|| {
            for ticket in [Ticket::Old, Ticket::Peer] {
                queued.push(ticket);
                if let Some(waker) = host.take() {
                    if protected {
                        contain(|| waker.wake());
                    } else {
                        let _ = catch_unwind(AssertUnwindSafe(|| waker.wake()));
                    }
                }
            }
        }));
        assert_eq!(disposals.load(Ordering::Relaxed), 1);
        if protected {
            assert!(delivery.is_ok());
            assert_eq!(queued, [Ticket::Old, Ticket::Peer]);
        } else {
            assert_eq!(
                delivery.unwrap_err().downcast_ref::<&str>(),
                Some(&"payload drop")
            );
            assert_eq!(queued, [Ticket::Old]);
        }
    }
}

#[test]
fn displaced_hint_cannot_skip_owned_cancellation_or_ready_notification() {
    for protected in [false, true] {
        for owned_call in [false, true] {
            let disposals = Arc::new(AtomicUsize::new(0));
            let mut slot = Some(BrokenHint::waker(true, &disposals));
            let mut queue = Queue::default();
            let cleanup = catch_unwind(AssertUnwindSafe(|| {
                let previous = slot.take();
                if protected && owned_call {
                    queue.step(Event::CancelRequest, Rule::Candidate);
                }
                if protected {
                    contain(|| drop(previous));
                } else {
                    drop(previous);
                }
                if !protected && owned_call {
                    queue.step(Event::CancelRequest, Rule::Candidate);
                } else if !owned_call {
                    // Replacement found work already queued: notify the new hint.
                    queue.visible.hints += 1;
                }
            }));
            if let Err(payload) = cleanup {
                assert!(!protected);
                contain(|| drop(payload));
            }
            assert!(slot.is_none());
            assert_eq!(disposals.load(Ordering::Relaxed), 1);
            assert_eq!(queue.cancelled, protected && owned_call);
            assert_eq!(queue.visible.hints, usize::from(protected && !owned_call));
        }
    }
}

// Only the detached snapshot and its last owners are modeled here. The queue
// history above independently checks coalescing, FIFO and stale notifications.
struct Subscription(Option<Waker>);

impl Drop for Subscription {
    fn drop(&mut self) {
        let hint = self.0.take();
        contain(|| drop(hint));
    }
}

struct TicketHint(Weak<Mutex<Queue>>);

impl Wake for TicketHint {
    fn wake(self: Arc<Self>) {
        if let Some(queue) = self.0.upgrade() {
            queue
                .lock()
                .unwrap()
                .step(Event::CancelWake, Rule::Candidate);
        }
    }
}

#[test]
fn retained_token_after_park_needs_a_live_route_and_isolated_fanout() {
    for subscribed in [false, true] {
        for isolate_each in [false, true] {
            for release_first in [false, true] {
                let queue = Arc::new(Mutex::new(Queue::default()));
                let disposals = Arc::new(AtomicUsize::new(0));
                let mut owners = vec![Arc::new(Subscription(Some(BrokenHint::waker(
                    false, &disposals,
                ))))];
                if subscribed {
                    let hint = Waker::from(Arc::new(TicketHint(Arc::downgrade(&queue))));
                    owners.push(Arc::new(Subscription(Some(hint))));
                }
                let weak: Vec<_> = owners.iter().map(Arc::downgrade).collect();
                for event in [
                    Event::Register,
                    Event::Park,
                    Event::Check,
                    Event::Arm,
                    Event::CancelRequest,
                ] {
                    queue.lock().unwrap().step(event, Rule::Candidate);
                }
                let batch: Vec<_> = weak.iter().filter_map(Weak::upgrade).collect();
                if release_first {
                    owners.clear();
                }
                // A catch around the entire batch can suppress the error but
                // still lose the final ticket. No producer reply rescues it.
                contain(|| {
                    for sub in batch {
                        let notify = || sub.0.as_ref().unwrap().wake_by_ref();
                        if isolate_each {
                            contain(notify);
                        } else {
                            notify();
                        }
                    }
                });
                drop(owners);
                assert!(weak.iter().all(|w| w.upgrade().is_none()));
                assert_eq!(disposals.load(Ordering::Relaxed), 1);
                let mut q = queue.lock().unwrap();
                let delivered = subscribed && isolate_each;
                assert!(q.cancelled);
                assert_eq!(q.visible.hints, usize::from(delivered));
                assert_eq!(q.visible.armed, !delivered);
                assert_eq!(q.visible.fifo.pop_front(), delivered.then_some(Ticket::Old));
                assert!(q.visible.fifo.is_empty());
                if delivered {
                    q.step(Event::Retire, Rule::Candidate);
                    assert!(!q.registered);
                }
            }
        }
    }
}

#[test]
fn last_registration_release_is_isolated_on_either_owner() {
    for release_first in [false, true] {
        let disposals = Arc::new(AtomicUsize::new(0));
        let owner = Arc::new(Subscription(Some(BrokenHint::waker(true, &disposals))));
        let captured = Arc::downgrade(&owner).upgrade().unwrap();
        captured.0.as_ref().unwrap().wake_by_ref();
        let (first, last) = if release_first {
            (owner, captured)
        } else {
            (captured, owner)
        };
        drop(first);
        assert_eq!(disposals.load(Ordering::Relaxed), 0);
        drop(last);
        assert_eq!(disposals.load(Ordering::Relaxed), 1);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    PublishAndReply,
    RetainedCall,
    Spin,
    Parent,
    Left,
    Right,
    Pack,
}

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Runnable,
    Waiting,
    Idle,
    // Observation by the test harness, NOT a status returned to a host.
    DoesNotReturn,
}

struct Actor {
    ready: VecDeque<Job>,
    helper: u32,
    result: Option<u32>,
    reply: bool,
    parent_waiting: bool,
    outputs: [Option<u32>; 2],
    trace: Vec<Job>,
}

impl Actor {
    fn new(jobs: impl IntoIterator<Item = Job>) -> Self {
        Self {
            ready: jobs.into_iter().collect(),
            helper: 1,
            result: None,
            reply: false,
            parent_waiting: false,
            outputs: [None; 2],
            trace: Vec::new(),
        }
    }

    fn drive(&mut self, limit: Option<NonZeroUsize>) -> Stop {
        let adopted = self.helper;
        let start = self.trace.len();
        while limit.is_none_or(|n| self.trace.len() - start < n.get()) {
            let Some(job) = self.ready.pop_front() else {
                break;
            };
            self.trace.push(job);
            match job {
                Job::PublishAndReply => {
                    self.helper = 32;
                    self.reply = true;
                }
                Job::RetainedCall => self.result = Some(10 + adopted),
                Job::Spin => return Stop::DoesNotReturn,
                Job::Parent => self.parent_waiting = true,
                Job::Left | Job::Right => {
                    if job == Job::Left {
                        self.outputs[0] = Some(1);
                    } else {
                        self.outputs[1] = Some(2);
                    }
                    if self.outputs.iter().all(Option::is_some) {
                        self.ready.push_back(Job::Pack);
                    }
                }
                Job::Pack => {
                    assert!(self.parent_waiting);
                    self.result = Some(self.outputs[0].unwrap() * 100 + self.outputs[1].unwrap());
                    self.parent_waiting = false;
                }
            }
        }
        if !self.ready.is_empty() {
            Stop::Runnable
        } else if self.parent_waiting {
            Stop::Waiting
        } else {
            Stop::Idle
        }
    }
}

#[test]
fn publication_is_not_a_return_and_a_turn_is_not_preemption() {
    for limit in [None, NonZeroUsize::new(2), NonZeroUsize::new(1)] {
        let mut actor = Actor::new([Job::PublishAndReply, Job::Spin]);
        let stop = actor.drive(limit);
        assert!(actor.reply);
        if limit == NonZeroUsize::new(1) {
            assert_eq!(stop, Stop::Runnable);
            assert_eq!(actor.drive(limit), Stop::DoesNotReturn);
        } else {
            assert_eq!(stop, Stop::DoesNotReturn);
        }
        let mut reversed = Actor::new([Job::Spin, Job::PublishAndReply]);
        assert_eq!(reversed.drive(limit), Stop::DoesNotReturn);
        assert!(!reversed.reply);
    }
}

#[test]
fn only_a_new_outer_drive_changes_the_ordinary_call() {
    let jobs = [Job::PublishAndReply, Job::RetainedCall];
    let mut drain = Actor::new(jobs);
    assert_eq!(drain.drive(None), Stop::Idle);
    assert_eq!(drain.result, Some(11));
    let mut split = Actor::new(jobs);
    assert_eq!(split.drive(NonZeroUsize::new(1)), Stop::Runnable);
    assert_eq!(split.result, None);
    assert_eq!(split.drive(NonZeroUsize::new(1)), Stop::Idle);
    assert_eq!(split.result, Some(42));
    assert_eq!(drain.trace, split.trace);
}

#[test]
fn count_frameless_dispatches_and_stop_on_real_quiescence() {
    for n in 1..=5 {
        let mut actor = Actor::new([Job::Parent, Job::Left, Job::Right]);
        let expected = [Job::Parent, Job::Left, Job::Right, Job::Pack];
        for chunk in expected.chunks(n) {
            let start = actor.trace.len();
            let status = actor.drive(NonZeroUsize::new(n));
            assert_eq!(&actor.trace[start..], chunk);
            if chunk.ends_with(&[Job::Pack]) {
                assert_eq!(status, Stop::Idle);
                assert_eq!(actor.result, Some(102));
            } else {
                assert_eq!(status, Stop::Runnable);
                assert_eq!(actor.result, None);
            }
        }
    }
    let mut waiting = Actor::new([Job::Parent]);
    assert_eq!(waiting.drive(NonZeroUsize::new(1)), Stop::Waiting);
    waiting.ready.extend([Job::Right, Job::Left]);
    assert_eq!(waiting.drive(None), Stop::Idle);
    assert_eq!(waiting.result, Some(102));
}
