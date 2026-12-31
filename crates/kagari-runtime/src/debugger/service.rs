//! One exchange stays reserved during preparation. A private one-shot reply
//! survives resume only if the actor finished the request before invalidation.

use std::{
    sync::{
        Arc,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    task::{Wake, Waker},
};

use kagari_base::cancellation::{CancellationToken, Cancelled};

use super::{
    Channel, DebugEndpoint, DebugError, DebugState, EditValue, InspectPolicy, InspectQuery,
    InspectReply, MAX_PAGE, MAX_TEXT, StepRequest, StopId, ThreadId,
};

type Reply = Result<InspectReply, DebugError>;

pub(super) struct Exchange {
    query: Option<InspectQuery>,
    reply: SyncSender<Reply>,
}

impl DebugEndpoint {
    /// Submit one bounded request and wait for the actor. Concurrent requests
    /// return `Busy`; a lost stop never supplies a reply from a later stop.
    pub fn inspect(&self, stop: StopId, query: InspectQuery) -> Reply {
        // Invalidation drops the only sender. A committed response belongs to
        // this caller even if a different stop has already started.
        self.submit(stop, query)?
            .recv()
            .unwrap_or(Err(DebugError::StaleStop))
    }

    fn submit(&self, stop: StopId, mut query: InspectQuery) -> Result<Receiver<Reply>, DebugError> {
        let fits = match &mut query {
            InspectQuery::ReleaseHandles => true,
            InspectQuery::Threads(page)
            | InspectQuery::ThreadStack { page, .. }
            | InspectQuery::ThreadLocals { page, .. }
            | InspectQuery::Stack(page)
            | InspectQuery::Locals { page, .. }
            | InspectQuery::Children { page, .. } => page.count <= MAX_PAGE,
            InspectQuery::Evaluate {
                expression: text, ..
            }
            | InspectQuery::SetVariable {
                value: EditValue::String(text) | EditValue::Scalar(text),
                ..
            } => {
                // Never enqueue excess caller capacity.
                if text.len() <= MAX_TEXT && text.capacity() > MAX_TEXT {
                    *text = text.as_str().to_owned();
                }
                text.capacity() <= MAX_TEXT
            }
            InspectQuery::SetVariable {
                value: EditValue::Reference(_),
                ..
            } => true,
        };
        let mut inbox = self.0.lock();
        match inbox.state {
            DebugState::Disabled => return Err(DebugError::Closed),
            DebugState::Listening => return Err(DebugError::NotAttached),
            DebugState::Attached => {}
        }
        if inbox.stopped != Some(stop) {
            return Err(DebugError::StaleStop);
        }
        if inbox.request.is_some() {
            return Err(DebugError::Busy);
        }
        if !fits {
            return Err(DebugError::Budget);
        }
        let (reply, receipt) = sync_channel(1);
        inbox.request = Some(Exchange {
            query: Some(query),
            reply,
        });
        self.0.changed.notify_all();
        Ok(receipt)
    }
}

struct Interrupt {
    channel: Arc<Channel>,
    id: StopId,
}

impl Wake for Interrupt {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let mut inbox = self.channel.lock();
        if inbox.stopped == Some(self.id) {
            inbox.resume();
            self.channel.changed.notify_all();
        }
    }
}

pub(crate) struct Stop {
    signal: Arc<Interrupt>,
    pub(crate) id: StopId,
    pub(crate) thread: ThreadId,
    pub(crate) policy: InspectPolicy,
    pub(crate) interrupt: Arc<CancellationToken>,
}

impl Stop {
    pub(super) fn new(
        id: StopId,
        thread: ThreadId,
        channel: Arc<Channel>,
        policy: InspectPolicy,
    ) -> Self {
        Self {
            signal: Arc::new(Interrupt { channel, id }),
            id,
            thread,
            policy,
            interrupt: Arc::default(),
        }
    }

    /// Only `finish` runs under the control lock. It may commit a prepared
    /// store and its barrier, but must never collect, invoke Host or run Script.
    pub(crate) fn serve<S, T>(
        &self,
        cancel: &CancellationToken,
        state: &mut S,
        mut prepare: impl FnMut(&mut S, InspectQuery) -> Result<T, DebugError>,
        mut finish: impl FnMut(&mut S, T) -> Reply,
    ) -> Result<Option<StepRequest>, Cancelled> {
        // Registration may wake inline, before the first lock acquisition.
        let _subscription = cancel.subscribe(Waker::from(self.signal.clone()));
        let channel = &self.signal.channel;
        let mut inbox = channel.lock();
        while inbox.stopped == Some(self.id) && cancel.check().is_ok() {
            let Some(query) = inbox.request.as_mut().and_then(|req| req.query.take()) else {
                inbox = channel.wait(inbox);
                continue;
            };
            drop(inbox);
            let prepared = prepare(state, query);
            inbox = channel.lock();
            if inbox.stopped != Some(self.id) || cancel.check().is_err() {
                break;
            }
            // The exchange cannot change while this stop remains current.
            // Commit and publish before Continue/Detach can acquire the lock.
            let request = inbox.request.take().expect("reserved inspection");
            let reply = prepared.and_then(|ready| finish(state, ready));
            let _ = request.reply.try_send(reply);
        }
        let request = inbox.step.take();
        cancel.check()?;
        Ok(request)
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        // Also release request waiters if a host getter unwinds.
        self.signal.wake_by_ref();
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::{sync::mpsc, thread};

    use kagari_base::cancellation::CancellationToken;
    use rstest::rstest;

    use crate::debugger::{
        Breakpoint, DebugCommand, DebugController, EditValue, InspectHandle, InspectQuery,
        InspectReply,
    };

    #[rstest]
    #[case::continue_first(false, false)]
    #[case::detach_first(true, false)]
    #[case::continue_after_commit(false, true)]
    #[case::detach_after_commit(true, true)]
    fn resume_and_edit_have_one_order(#[case] detach: bool, #[case] edit_first: bool) {
        let (mut controller, endpoint) = DebugController::listen(Default::default());
        endpoint.send(DebugCommand::Attach).unwrap();
        endpoint.send(DebugCommand::Pause).unwrap();
        let token = CancellationToken::default();
        let site = Breakpoint {
            image_id: 1,
            body_index: 0,
            pc: 1,
        };
        let stop = controller
            .before_instruction(site, 1, &token, |_| unreachable!(), |_| unreachable!())
            .unwrap()
            .unwrap();
        let id = stop.id;
        let receipt = endpoint
            .submit(
                id,
                InspectQuery::SetVariable {
                    target: InspectHandle { stop: id, index: 0 },
                    value: EditValue::Scalar("42".into()),
                },
            )
            .unwrap();
        let (at_boundary, entered) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut stored = 3;
            stop.serve(
                &token,
                &mut stored,
                |_, query| {
                    let InspectQuery::SetVariable {
                        value: EditValue::Scalar(text),
                        ..
                    } = query
                    else {
                        panic!()
                    };
                    let next = text.parse::<i32>().unwrap();
                    if !edit_first {
                        at_boundary.send(()).unwrap();
                        wait.recv().unwrap();
                    }
                    Ok(next)
                },
                |stored, next| {
                    *stored = next;
                    at_boundary.send(()).unwrap();
                    Ok(InspectReply::Updated)
                },
            )
            .unwrap();
            stored
        });
        entered.recv().unwrap();
        endpoint
            .send(if detach {
                DebugCommand::Detach
            } else {
                DebugCommand::Continue(id)
            })
            .unwrap();
        if !edit_first {
            release.send(()).unwrap();
        }
        let stored = worker.join().unwrap();
        // Deliberately defer receiving until after invalidation and actor exit.
        if edit_first {
            assert_eq!(stored, 42);
            assert!(matches!(receipt.recv(), Ok(Ok(InspectReply::Updated))));
        } else {
            assert_eq!(stored, 3);
            assert!(receipt.recv().is_err());
        }
    }
}
