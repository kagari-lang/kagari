//! The only runtime boundary. Keep opaque runtime stop and handle tokens here;
//! each inspection object owns exactly one generation of coordinates.

use std::{collections::HashMap, sync::Arc};

use kagari_runtime::debugger::{
    Breakpoint, DebugCommand, DebugEndpoint, DebugError, DebugEvent, EditValue, FrameOrigin,
    InspectHandle, InspectQuery, InspectReply, MAX_HANDLES, Page, StopId, StopReason, ThreadId,
    ThreadKind, ThreadState,
};

pub(crate) trait Actor: Send + Sync {
    fn command(&self, command: DebugCommand) -> Result<(), DebugError>;

    fn poll(self: Arc<Self>) -> Result<Option<Event>, DebugError>;
}

pub(crate) enum Event {
    Log(Breakpoint, String),
    Stop {
        thread: ThreadKind,
        reason: StopReason,
        diagnostic: Option<String>,
        site: Breakpoint,
        inspection: Box<dyn Inspection>,
    },
}

pub(crate) struct Frame {
    pub depth: usize,
    pub name: String,
    pub site: Breakpoint,
    pub origin: Option<FrameOrigin>,
}

pub(crate) struct Row {
    pub name: String,
    pub ty: String,
    pub value: String,
    pub handle: usize,
    pub children: usize,
    pub indexed: bool,
    pub writable: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Motion {
    Continue,
    Into,
    Over,
    Out,
    Cursor(Breakpoint),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameKey {
    pub thread: ThreadKind,
    pub depth: usize,
}

pub(crate) enum Parent {
    Locals(FrameKey),
    Children(usize),
}

pub(crate) enum Edit {
    Scalar(String),
    String(String),
    Reference(usize),
}

pub(crate) type ThreadPage = (usize, Vec<(ThreadKind, ThreadState)>);

pub(crate) trait Inspection {
    fn is_current(&self) -> bool {
        true
    }

    fn release_handles(&mut self) -> Result<(), DebugError>;

    fn resume(&self, motion: Motion) -> Result<(), DebugError>;

    fn threads(&mut self, page: Page) -> Result<ThreadPage, DebugError>;

    fn stack(&self, thread: ThreadKind, page: Page) -> Result<(usize, Vec<Frame>), DebugError>;

    fn evaluate(&self, depth: usize, expression: String) -> Result<String, DebugError>;

    fn variables(
        &mut self,
        parent: Parent,
        page: Page,
        getters: bool,
    ) -> Result<(usize, Vec<Row>), DebugError>;

    fn edit(&mut self, handle: usize, value: Edit) -> Result<(), DebugError>;
}

struct Live {
    endpoint: Arc<DebugEndpoint>,
    stop: StopId,
    threads: HashMap<ThreadKind, ThreadId>,
    handles: Vec<InspectHandle>,
}

impl Actor for DebugEndpoint {
    fn command(&self, command: DebugCommand) -> Result<(), DebugError> {
        self.send(command)
    }

    fn poll(self: Arc<Self>) -> Result<Option<Event>, DebugError> {
        Ok(self.try_recv()?.map(|event| match event {
            DebugEvent::Output { site, text } => Event::Log(site, text),
            DebugEvent::Stopped {
                id,
                thread,
                reason,
                diagnostic,
                site,
                ..
            } => Event::Stop {
                thread: thread.kind(),
                reason,
                diagnostic,
                site,
                inspection: Box::new(Live {
                    endpoint: self,
                    stop: id,
                    threads: HashMap::from([(thread.kind(), thread)]),
                    handles: Vec::new(),
                }),
            },
        }))
    }
}

impl Live {
    fn query(&self, query: InspectQuery) -> Result<InspectReply, DebugError> {
        self.endpoint.inspect(self.stop, query)
    }

    fn thread(&self, kind: ThreadKind) -> Result<ThreadId, DebugError> {
        self.threads
            .get(&kind)
            .copied()
            .ok_or(DebugError::Unavailable)
    }

    fn handle(&self, index: usize) -> Result<InspectHandle, DebugError> {
        self.handles
            .get(index)
            .copied()
            .ok_or(DebugError::StaleHandle)
    }
}

impl Inspection for Live {
    fn is_current(&self) -> bool {
        self.endpoint.is_current(self.stop)
    }

    fn release_handles(&mut self) -> Result<(), DebugError> {
        match self.query(InspectQuery::ReleaseHandles)? {
            InspectReply::Updated => {
                self.handles.clear();
                Ok(())
            }
            _ => Err(DebugError::Unavailable),
        }
    }

    fn resume(&self, motion: Motion) -> Result<(), DebugError> {
        self.endpoint.send(match motion {
            Motion::Continue => DebugCommand::Continue(self.stop),
            Motion::Into => DebugCommand::StepInto(self.stop),
            Motion::Over => DebugCommand::StepOver(self.stop),
            Motion::Out => DebugCommand::StepOut(self.stop),
            Motion::Cursor(site) => DebugCommand::RunToCursor(self.stop, site),
        })
    }

    fn threads(&mut self, page: Page) -> Result<ThreadPage, DebugError> {
        let InspectReply::Threads { total, threads } = self.query(InspectQuery::Threads(page))?
        else {
            return Err(DebugError::Unavailable);
        };
        if total > MAX_HANDLES {
            return Err(DebugError::Budget);
        }
        let mut rows = Vec::with_capacity(threads.len());
        for thread in threads {
            let kind = thread.id.kind();
            if thread.state == ThreadState::Active {
                if self.thread(kind)? != thread.id {
                    return Err(DebugError::Unavailable);
                }
            } else if self.threads.insert(kind, thread.id).is_some() {
                return Err(DebugError::Unavailable);
            }
            rows.push((kind, thread.state));
        }
        Ok((total, rows))
    }

    fn stack(&self, kind: ThreadKind, page: Page) -> Result<(usize, Vec<Frame>), DebugError> {
        let thread = self.thread(kind)?;
        let InspectReply::Stack { total, frames } =
            self.query(InspectQuery::ThreadStack { thread, page })?
        else {
            return Err(DebugError::Unavailable);
        };
        Ok((
            total,
            frames
                .into_iter()
                .map(|f| Frame {
                    depth: f.depth,
                    name: f.function,
                    site: f.site,
                    origin: f.origin,
                })
                .collect(),
        ))
    }

    fn evaluate(&self, depth: usize, expression: String) -> Result<String, DebugError> {
        match self.query(InspectQuery::Evaluate { depth, expression })? {
            InspectReply::Evaluated(value) => Ok(value),
            _ => Err(DebugError::Unavailable),
        }
    }

    fn variables(
        &mut self,
        parent: Parent,
        page: Page,
        getters: bool,
    ) -> Result<(usize, Vec<Row>), DebugError> {
        let query = match parent {
            Parent::Locals(frame) => InspectQuery::ThreadLocals {
                thread: self.thread(frame.thread)?,
                depth: frame.depth,
                page,
            },
            Parent::Children(index) => InspectQuery::Children {
                parent: self.handle(index)?,
                page,
                invoke_getters: getters,
            },
        };
        let InspectReply::Variables { total, variables } = self.query(query)? else {
            return Err(DebugError::Unavailable);
        };
        let rows = variables
            .into_iter()
            .map(|v| {
                let handle = if let Some(index) = self.handles.iter().position(|&h| h == v.handle) {
                    index
                } else {
                    if self.handles.len() >= MAX_HANDLES {
                        return Err(DebugError::Budget);
                    }
                    self.handles.push(v.handle);
                    self.handles.len() - 1
                };
                Ok(Row {
                    name: v.name,
                    ty: v.ty,
                    value: v.value,
                    handle,
                    children: v.children,
                    indexed: v.indexed,
                    writable: v.writable,
                })
            })
            .collect::<Result<_, DebugError>>()?;
        Ok((total, rows))
    }

    fn edit(&mut self, index: usize, value: Edit) -> Result<(), DebugError> {
        let target = self.handle(index)?;
        let value = match value {
            Edit::Scalar(text) => EditValue::Scalar(text),
            Edit::String(text) => EditValue::String(text),
            Edit::Reference(index) => EditValue::Reference(self.handle(index)?),
        };
        let replaced = !matches!(value, EditValue::Scalar(_));
        match self.query(InspectQuery::SetVariable { target, value })? {
            InspectReply::Updated => {
                if replaced {
                    self.handles.clear();
                }
                Ok(())
            }
            _ => Err(DebugError::Unavailable),
        }
    }
}
