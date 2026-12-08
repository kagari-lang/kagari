use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    task::Wake,
};

use crate::kernel::vm::Fault;

use super::lock;

pub(in crate::kernel) type TaskId = u64;

#[derive(Default)]
pub(in crate::kernel) struct ReadyQueue(Arc<Mutex<Queue>>);

#[derive(Default)]
struct Queue {
    tasks: VecDeque<Arc<Ticket>>,
    active: usize,
    closed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Queued,
    Running,
    Notified,
    Retired,
}

pub(in crate::kernel) struct Ticket {
    id: TaskId,
    queue: Weak<Mutex<Queue>>,
    state: Mutex<State>,
}

impl ReadyQueue {
    pub(in crate::kernel) fn admit(&self, id: TaskId) -> Result<Arc<Ticket>, Fault> {
        let mut queue = lock(&self.0);
        // One notification per live task. Neither wake nor requeue allocates.
        let active = queue
            .active
            .checked_add(1)
            .ok_or(Fault::AllocationFailure)?;
        let additional = active - queue.tasks.len();
        queue
            .tasks
            .try_reserve(additional)
            .map_err(|_| Fault::AllocationFailure)?;
        queue.active = active;
        let ticket = Arc::new(Ticket {
            id,
            queue: Arc::downgrade(&self.0),
            state: Mutex::new(State::Queued),
        });
        queue.tasks.push_back(ticket.clone());
        Ok(ticket)
    }

    pub(in crate::kernel) fn pop(&self) -> Option<TaskId> {
        let mut queue = lock(&self.0);
        let ticket = queue.tasks.pop_front()?;
        *lock(&ticket.state) = State::Running;
        Some(ticket.id)
    }

    pub(in crate::kernel) fn has_ready(&self) -> bool {
        !lock(&self.0).tasks.is_empty()
    }

    pub(in crate::kernel) fn close(&self) {
        let mut queue = lock(&self.0);
        queue.closed = true;
        queue.tasks.clear();
    }
}

impl Ticket {
    /// A notification during a slice becomes visible only after the new task
    /// state is installed. Budget yields go to the FIFO tail even without one.
    pub(in crate::kernel) fn park(self: &Arc<Self>, runnable: bool) {
        let queue = self.queue.upgrade().expect("actor owns active ticket");
        let mut queue = lock(&queue);
        let mut state = lock(&self.state);
        debug_assert!(matches!(*state, State::Running | State::Notified));
        if runnable || *state == State::Notified {
            *state = State::Queued;
            queue.tasks.push_back(self.clone());
        } else {
            *state = State::Idle;
        }
    }

    pub(in crate::kernel) fn retire(&self) {
        let Some(queue) = self.queue.upgrade() else {
            return;
        };
        let mut queue = lock(&queue);
        let mut state = lock(&self.state);
        if *state == State::Retired {
            return;
        }
        if *state == State::Queued {
            // Explicit scope close can retire a task without dispatching it.
            queue.tasks.retain(|ticket| ticket.id != self.id);
        }
        *state = State::Retired;
        queue.active -= 1;
    }
}

impl Wake for Ticket {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let Some(queue) = self.queue.upgrade() else {
            return;
        };
        let mut queue = lock(&queue);
        if queue.closed {
            return;
        }
        let mut state = lock(&self.state);
        match *state {
            State::Idle => {
                *state = State::Queued;
                queue.tasks.push_back(self.clone());
            }
            State::Running => *state = State::Notified,
            State::Queued | State::Notified | State::Retired => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::task::Wake;

    use crate::kernel::task::FutureWait;

    use super::ReadyQueue;

    #[test]
    fn notification_before_and_during_park_is_coalesced_behind_ready_sibling() {
        let ready = ReadyQueue::default();
        let first = ready.admit(1).unwrap();
        let second = ready.admit(2).unwrap();
        let wait = FutureWait::default();
        wait.signal();

        assert_eq!(ready.pop(), Some(1));
        let registration = wait.register(&first).unwrap();
        first.wake_by_ref();
        first.park(false);
        assert_eq!(ready.pop(), Some(2));
        second.retire();
        assert_eq!(ready.pop(), Some(1));
        first.retire();
        drop(registration);
        first.wake_by_ref();
        assert!(!ready.has_ready());
    }

    #[test]
    fn signal_wakes_shared_waiters_but_not_removed_registrations() {
        let ready = ReadyQueue::default();
        let wait = FutureWait::default();
        let mut registrations = Vec::new();
        let mut tickets = Vec::new();
        for id in 1..=3 {
            let ticket = ready.admit(id).unwrap();
            assert_eq!(ready.pop(), Some(id));
            registrations.push(wait.register(&ticket).unwrap());
            ticket.park(false);
            if id == 1 {
                // This waiter went away without completing the shared Future.
                drop(registrations.pop());
            }
            tickets.push(ticket);
        }
        assert!(!ready.has_ready());
        wait.signal();
        let mut notified = [ready.pop().unwrap(), ready.pop().unwrap()];
        notified.sort_unstable();
        assert_eq!(notified, [2, 3]);
        tickets[1].retire();
        tickets[2].retire();
        wait.signal();
        assert!(!ready.has_ready());
    }
}
