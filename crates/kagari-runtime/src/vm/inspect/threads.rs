//! Stop-local selection over the running banks and the scheduler's inactive tickets.

use std::iter;

use super::{
    Inspection, Path, Result, frame_at, page_range,
    value::{Data, Node, View},
};
use crate::{
    debugger::{DebugError, DebugThread, InspectReply, Page, ThreadId, ThreadKind, ThreadState},
    task::ready::TaskId,
    vm::{
        Execution, Fault,
        parking::{ParkedChain, SavedHome},
    },
};

impl Inspection<'_> {
    pub(super) fn threads(&mut self, exec: &Execution<'_>, page: Page) -> Result<InspectReply> {
        // The task map cannot change while stopped. No snapshot or historical
        // thread registry is needed, including for private branch retirement.
        let tasks = exec.tasks.as_deref().map(|runtime| runtime.debug_tasks());
        let total = 1 + tasks.as_ref().map_or(0, ExactSizeIterator::len);
        let range = page_range(page, total);
        self.charge(range.len() * size_of::<DebugThread>())?;
        let active = DebugThread {
            id: self.active,
            state: ThreadState::Active,
        };
        let others = tasks.into_iter().flatten().map(|(id, state)| DebugThread {
            id: self.active.task(id),
            state,
        });
        let threads = iter::once(active)
            .chain(others)
            .skip(range.start)
            .take(range.len())
            .collect();
        Ok(InspectReply::Threads { total, threads })
    }

    pub(super) fn inactive(&self, thread: ThreadId) -> Result<Option<TaskId>> {
        if thread == self.active {
            return Ok(None);
        }
        match thread.kind() {
            ThreadKind::Task(id) if self.active.task(id) == thread => Ok(Some(id)),
            _ => Err(DebugError::Unavailable),
        }
    }

    pub(super) fn thread_stack(
        &mut self,
        exec: &mut Execution<'_>,
        thread: ThreadId,
        page: Page,
    ) -> Result<InspectReply> {
        let Some(id) = self.inactive(thread)? else {
            let debugger = exec.debugger.as_ref().expect("stopped actor");
            return self.stack(exec.scratch.frames.len(), page, |depth| {
                let frame = frame_at(exec, depth)?;
                Ok((frame, exec.resolved(frame), debugger.activation(depth)))
            });
        };
        let tasks = exec.tasks.as_deref_mut().ok_or(DebugError::Unavailable)?;
        let Some((chain, run)) = tasks.debug_stack(id)? else {
            return Ok(InspectReply::Stack {
                total: 0,
                frames: Vec::new(),
            });
        };
        self.stack(chain.requirements().1, page, |depth| {
            let (frame, lease) = chain.debug_frame(depth).ok_or(DebugError::Unavailable)?;
            Ok((frame, lease.resolved(), run.activation(depth)))
        })
    }

    pub(super) fn chain<'a>(exec: &'a Execution<'_>, id: TaskId) -> Result<&'a ParkedChain> {
        exec.tasks
            .as_deref()
            .and_then(|runtime| runtime.debug_chain(id))
            .ok_or(DebugError::Unavailable)
    }

    pub(super) fn local_node<'a, 'vm>(
        &mut self,
        exec: &'a mut Execution<'vm>,
        path: &Path,
    ) -> Result<(View<'a, 'vm>, Result<Node>)>
    where
        Self: 'a,
    {
        let Some(id) = path.parked else {
            let view = View::new(
                exec,
                frame_at(exec, path.depth)?,
                self.policy,
                self.interrupt,
            );
            let node = view.local(path);
            return Ok((view, node));
        };
        let chain = Self::chain(exec, id)?;
        let home = chain
            .debug_home(exec.heap, path.depth, path.record)
            .map_err(|fault| match fault {
                Fault::InvalidEntry => DebugError::Unavailable,
                _ => DebugError::Storage,
            })?;
        let data = match home {
            SavedHome::Missing => Data::Missing("<unavailable>"),
            SavedHome::Scalar(bits) => Data::Scalar(bits),
            SavedHome::Ref(slot) => Data::Ref(slot),
            SavedHome::Pack(pack) => {
                let bytes = pack
                    .inspection_bytes(chain)
                    .map_err(|_| DebugError::Storage)?;
                self.charge(bytes)?;
                self.check()?;
                // SAFETY: this stop published the running banks. Parked chains
                // have registered roots. Only the pack plan survives the poll.
                unsafe { exec.poll_heap(pack.bytes) }.map_err(|_| DebugError::Storage)?;
                self.check()?;
                let chain = exec
                    .tasks
                    .as_deref()
                    .and_then(|runtime| runtime.debug_chain(id))
                    .ok_or(DebugError::Unavailable)?;
                Data::Ref(
                    pack.materialize(chain, exec.heap)
                        .map_err(|_| DebugError::Storage)?,
                )
            }
        };
        // The immutable view prevents another managed poll until the summary or
        // child page is owned. No materialized slot lives in a handle.
        let (_, lease) = Self::chain(exec, id)?
            .debug_frame(path.depth)
            .ok_or(DebugError::Unavailable)?;
        let view = View::parked(exec, &lease.descriptors, self.policy, self.interrupt);
        let node = view.saved(
            &lease.body.function().debug_local_type(path.record).storage,
            data,
        );
        Ok((view, node))
    }
}
