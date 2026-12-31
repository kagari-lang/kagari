//! Stopped-frame coordinates. A handle retains no GC roots: replay its checked
//! path against the published banks for each request. No slot crosses a request.

mod edit;
pub(crate) mod eval;
mod threads;
mod value;

use std::{collections::HashMap, mem::size_of, ops::Range, result};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::Origin;
use kagari_exec::abi::representation::SlotType;

use self::{
    edit::Edit,
    eval::Expression,
    value::{Data, Node, View},
};
use super::{CallFrame, Execution};
use crate::{
    code::Resolved,
    debugger::{
        ActivationId, Binding, Breakpoint, DebugError, FrameOrigin, InspectHandle, InspectPolicy,
        InspectQuery, InspectReply, MAX_HANDLES, MAX_RESPONSE_BYTES, MAX_TEXT, Page, StackFrame,
        StopId, ThreadId, Variable,
    },
    task::ready::TaskId,
};

type Result<T> = result::Result<T, DebugError>;
const MAX_DEPTH: usize = 32;

#[derive(Clone, PartialEq, Eq)]
struct Path {
    parked: Option<TaskId>,
    depth: usize,
    record: usize,
    children: Vec<usize>,
}

pub(super) enum Prepared {
    Read(InspectReply),
    Edit(Edit),
}

impl Prepared {
    pub(super) fn finish(
        self,
        exec: &mut Execution<'_>,
        inspection: &mut Inspection<'_>,
    ) -> Result<InspectReply> {
        match self {
            Self::Read(reply) => Ok(reply),
            Self::Edit(edit) => edit.commit(exec, inspection),
        }
    }
}

pub(super) struct Inspection<'a> {
    stop: StopId,
    active: ThreadId,
    read_only: bool,
    unpublished: usize,
    policy: InspectPolicy,
    interrupt: &'a CancellationToken,
    paths: Vec<Path>,
    base: usize,
    remaining: usize,
}

impl<'a> Inspection<'a> {
    pub(super) fn new(
        stop: StopId,
        active: ThreadId,
        read_only: bool,
        unpublished: usize,
        policy: InspectPolicy,
        interrupt: &'a CancellationToken,
    ) -> Self {
        Self {
            stop,
            active,
            read_only,
            unpublished,
            policy,
            interrupt,
            paths: Vec::new(),
            base: 0,
            remaining: 0,
        }
    }

    fn check(&self) -> Result<()> {
        self.interrupt.check().map_err(|_| DebugError::StaleStop)
    }

    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(DebugError::Budget)?;
        Ok(())
    }

    fn path(&self, handle: InspectHandle) -> Result<&Path> {
        if handle.stop != self.stop {
            return Err(DebugError::StaleHandle);
        }
        handle
            .index
            .checked_sub(self.base)
            .and_then(|i| self.paths.get(i))
            .ok_or(DebugError::StaleHandle)
    }

    fn handle(&mut self, path: Path) -> Result<InspectHandle> {
        let index = if let Some(index) = self.paths.iter().position(|p| *p == path) {
            index
        } else {
            if self.paths.len() >= MAX_HANDLES {
                return Err(DebugError::Budget);
            }
            self.paths.try_reserve(1).map_err(|_| DebugError::Budget)?;
            self.paths.push(path);
            self.paths.len() - 1
        };
        Ok(InspectHandle {
            stop: self.stop,
            index: self.base.checked_add(index).ok_or(DebugError::Budget)?,
        })
    }

    pub(super) fn prepare(
        &mut self,
        exec: &mut Execution<'_>,
        query: InspectQuery,
    ) -> Result<Prepared> {
        self.check()?;
        #[cfg(test)]
        exec.record_inspected_initializer();
        self.remaining = MAX_RESPONSE_BYTES - size_of::<InspectReply>();
        let checkpoint = self.paths.len();
        let result = match query {
            InspectQuery::Threads(page) => self.threads(exec, page),
            InspectQuery::ThreadStack { thread, page } => self.thread_stack(exec, thread, page),
            InspectQuery::Stack(page) => self.thread_stack(exec, self.active, page),
            InspectQuery::ThreadLocals {
                thread,
                depth,
                page,
            } => self.locals(exec, thread, depth, page),
            InspectQuery::Evaluate { depth, .. } if depth < self.unpublished => {
                Err(DebugError::Unavailable)
            }
            InspectQuery::Locals { depth, page } => self.locals(exec, self.active, depth, page),
            InspectQuery::Children {
                parent,
                page,
                invoke_getters,
            } => self.children(exec, parent, page, invoke_getters),
            InspectQuery::Evaluate { depth, expression } => {
                frame_at(exec, depth)?;
                let value = Expression::parse(&expression)
                    .and_then(|expr| expr.evaluate(exec, depth, self.policy))
                    .map_err(DebugError::evaluation)?;
                self.charge(value.len())?;
                Ok(InspectReply::Evaluated(label(&value)?))
            }
            InspectQuery::SetVariable { target, value } => {
                if self.read_only {
                    return Err(DebugError::ReadOnly);
                }
                return self.prepare_edit(exec, target, value).map(Prepared::Edit);
            }
            InspectQuery::ReleaseHandles => {
                self.invalidate()?;
                Ok(InspectReply::Updated)
            }
        };
        if result.is_err() {
            self.paths.truncate(checkpoint);
        }
        result.map(Prepared::Read)
    }

    fn invalidate(&mut self) -> Result<()> {
        self.base = self
            .base
            .checked_add(self.paths.len())
            .ok_or(DebugError::Budget)?;
        self.paths.clear();
        Ok(())
    }

    fn stack<'frame>(
        &mut self,
        total: usize,
        page: Page,
        select: impl Fn(usize) -> Result<(CallFrame, Resolved<'frame>, ActivationId)>,
    ) -> Result<InspectReply> {
        let range = page_range(page, total);
        let mut frames = Vec::with_capacity(range.len());
        for depth in range {
            self.check()?;
            let (frame, selected, activation) = select(depth)?;
            let body = selected.function();
            let symbols = &body.symbols;
            let pc = body.word_pc(frame.pc);
            let site = Breakpoint {
                image_id: symbols.image.image_id,
                body_index: selected.body.local().index(),
                pc,
            };
            let function = label(symbols.function.declaration.name().unwrap_or("<generated>"))?;
            self.charge(size_of::<StackFrame>() + function.len())?;
            let origin = match symbols
                .resolve_origin(pc, self.interrupt)
                .map_err(|_| DebugError::StaleStop)?
            {
                Some(origin @ Origin::Source { file, .. }) => {
                    let source = symbols.source(origin).ok_or(DebugError::Unavailable)?;
                    self.charge(source.uri.len())?;
                    Some(FrameOrigin::Source {
                        file: *file,
                        uri: source.uri.to_string(),
                        fingerprint: source.fingerprint,
                        span: source.span,
                    })
                }
                Some(Origin::Synthetic) => Some(FrameOrigin::Synthetic),
                None => None,
            };
            frames.push(StackFrame {
                activation,
                depth,
                site,
                epoch: symbols.image.epoch,
                function,
                origin,
            });
        }
        Ok(InspectReply::Stack { total, frames })
    }

    fn locals(
        &mut self,
        exec: &mut Execution<'_>,
        thread: ThreadId,
        depth: usize,
        page: Page,
    ) -> Result<InspectReply> {
        let parked = self.inactive(thread)?;
        // Keep only immutable code metadata while each saved value is admitted.
        let (frame, lease) = if let Some(task) = parked {
            let (frame, lease) = Self::chain(exec, task)?
                .debug_frame(depth)
                .ok_or(DebugError::Unavailable)?;
            (frame, lease.clone())
        } else {
            if depth < self.unpublished {
                return Err(DebugError::Unavailable);
            }
            let frame = frame_at(exec, depth)?;
            (frame, exec.resolved(frame).capture())
        };
        let body = lease.body.function();
        let pc = body.word_pc(frame.pc) as u32;
        let locals = body.debug_locals();
        // Same ambiguity rule as DebugPoint::watch, but one pass for all names.
        let mut homes = HashMap::<&str, Option<usize>>::new();
        for (index, local) in locals.iter().enumerate() {
            self.check()?;
            if !local.pcs.contains(&pc) {
                continue;
            }
            if let Some(home) = homes.get_mut(local.name.as_str()) {
                if let Some(first) = *home
                    && (locals[first].bank, locals[first].slot) != (local.bank, local.slot)
                {
                    *home = None;
                }
            } else {
                // Bound the per-request name index, including ambiguous names.
                // Inactive ranges and repeated records need no extra scratch.
                if homes.len() >= MAX_HANDLES {
                    return Err(DebugError::Budget);
                }
                homes.try_reserve(1).map_err(|_| DebugError::Budget)?;
                homes.insert(local.name.as_str(), Some(index));
            }
        }
        let total = homes.values().flatten().count();
        let range = page_range(page, total);
        let mut variables = Vec::with_capacity(range.len());
        let mut seen = 0;
        for (record, local) in locals.iter().enumerate() {
            if seen == range.end {
                break;
            }
            self.check()?;
            if !local.pcs.contains(&pc) || homes.get(local.name.as_str()) != Some(&Some(record)) {
                continue;
            }
            seen += 1;
            if seen <= range.start {
                continue;
            }
            let path = Path {
                parked,
                depth,
                record,
                children: Vec::new(),
            };
            let storage = &body.debug_local_type(record).storage;
            let binding = Binding {
                kind: local.kind,
                mutable: local.mutable,
                lexical_depth: local.depth,
                cell: matches!(storage, SlotType::Cell(_)),
            };
            // Parking can omit an individual watch-only edge. Keep its row and
            // type, but never turn the missing home into an editable place.
            let (view, local_node) = self.local_node(exec, &path)?;
            let node = match local_node {
                Err(DebugError::Unavailable) => Node {
                    ty: storage.semantic_type().clone(),
                    data: Data::Missing("<unavailable>"),
                    place: None,
                },
                result => result?,
            };
            variables.push(self.variable(&view, path, label(&local.name)?, node, Some(binding))?);
        }
        Ok(InspectReply::Variables { total, variables })
    }

    fn children(
        &mut self,
        exec: &mut Execution<'_>,
        parent: InspectHandle,
        page: Page,
        getters: bool,
    ) -> Result<InspectReply> {
        let path = self.path(parent)?.clone();
        if path.children.len() >= MAX_DEPTH {
            return Err(DebugError::Budget);
        }
        let (view, local) = self.local_node(exec, &path)?;
        let node = view.descendant(local?, &path, getters)?;
        let total = view.count(&node)?;
        let range = page_range(page, total);
        let mut variables = Vec::with_capacity(range.len());
        for index in range {
            self.check()?;
            let (name, child) = view.child(&node, index, getters)?;
            let mut next = path.clone();
            next.children.push(index);
            variables.push(self.variable(&view, next, name, child, None)?);
        }
        Ok(InspectReply::Variables { total, variables })
    }

    fn variable(
        &mut self,
        view: &View<'_, '_>,
        path: Path,
        name: String,
        node: Node,
        binding: Option<Binding>,
    ) -> Result<Variable> {
        let (ty, value, children, indexed) = view.summary(&node)?;
        self.charge(size_of::<Variable>() + name.capacity() + ty.capacity() + value.capacity())?;
        Ok(Variable {
            name,
            ty,
            value,
            handle: self.handle(path)?,
            children,
            indexed,
            writable: !self.read_only && node.place.is_some(),
            binding,
        })
    }
}

fn frame_at(exec: &Execution<'_>, depth: usize) -> Result<CallFrame> {
    exec.scratch
        .frames
        .iter()
        .rev()
        .nth(depth)
        .copied()
        .ok_or(DebugError::Unavailable)
}

fn page_range(page: Page, total: usize) -> Range<usize> {
    page.start.min(total)..page.start.saturating_add(page.count).min(total)
}

fn label(name: &str) -> Result<String> {
    if name.len() > MAX_TEXT {
        return Err(DebugError::Budget);
    }
    Ok(name.to_owned())
}
