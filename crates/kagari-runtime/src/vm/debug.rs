//! Synchronous observations of a host-owned root while driving ready work.
//! Observing a point does not suspend the VM or create another continuation.

use std::{slice, sync::Arc};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::{
    program::{DebugLocal, Origin},
    word::Opcode,
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::ConcreteFunctionIdentity,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    code::{BodyIndex, PreparedFunc, WatchType},
    heap::roots::Root,
};

use super::{
    CallFrame, Execution, ExecutionError, Fault, Location, TypedRoot, Value, driver::TaskHandle,
    frame::value::Value as Snapshot, poll_heap,
};

#[cfg(feature = "debugger")]
use crate::{
    api::runtime::diagnostics::fault_kind,
    code::{ExecPc, ProgramImage},
    debugger::Breakpoint,
    error::RuntimeErrorKind,
    vm::{Vm, inspect::Inspection},
};

#[cfg(feature = "debugger")]
impl Vm {
    pub(crate) fn debug_image(&self) -> &ProgramImage {
        &self.view.revision.code
    }
}

#[cfg(feature = "debugger")]
impl Execution<'_> {
    #[inline]
    pub(super) fn debug_boundary(&mut self, body: &PreparedFunc, pc: ExecPc) -> Result<(), Fault> {
        let Some(controller) = &mut self.debugger else {
            return Ok(());
        };
        controller
            .sync_frames(self.scratch.frames.len())
            .map_err(|_| Fault::AllocationFailure)?;
        if !controller.interested() {
            return Ok(());
        }
        let frame = self.publish_pc(pc);
        let site = Breakpoint {
            image_id: body.symbols.image.image_id,
            body_index: self.resolved(frame).body.local().index(),
            pc: body.word_pc(pc),
        };
        self.debug_site(site, None)
    }

    /// Stop before the owner converts the failure or retires any of its banks.
    /// An already located callback or producer failed on its own live stack.
    /// Returns true if cancellation interrupted the wait. A reentry owner
    /// must then make the original fault terminal before returning to Host.
    pub(super) fn debug_trap(&mut self, mut fault: &Fault, floor: usize) -> bool {
        if self.debugger.is_none()
            || self.scratch.frames.len() <= floor
            || self.cancel.check().is_err()
        {
            return false;
        }
        while let Fault::Conversion { cause, .. } | Fault::ConversionMember { cause, .. } = fault {
            fault = cause;
        }
        match fault {
            Fault::NativeCallback(error) if error.location.is_some() => return false,
            Fault::PairBranch(error) if error.location.is_some() => return false,
            Fault::TaskDependency(error) if error.original.location.is_some() => return false,
            _ => {}
        }
        let kind = fault_kind(fault);
        if kind == RuntimeErrorKind::Cancelled {
            return false;
        }
        let frame = *self.scratch.frames.last().expect("failing frame");
        let frame = self.publish_pc(frame.pc);
        let selected = self.resolved(frame);
        let body = selected.function();
        let site = Breakpoint {
            image_id: body.symbols.image.image_id,
            body_index: selected.body.local().index(),
            pc: body.word_pc(frame.pc),
        };
        matches!(
            self.debug_site(site, Some(kind.code())),
            Err(Fault::Cancelled)
        )
    }

    fn debug_site(&mut self, site: Breakpoint, trap: Option<&'static str>) -> Result<(), Fault> {
        let cancel = self.cancel;
        let count = self.scratch.frames.len();
        let controller = self.debugger.take().expect("listening activation");
        let policy = controller.policy();
        if controller.needs_registration(site) {
            let frame = *self.scratch.frames.last().expect("selected debugger frame");
            if controller
                .register(site, self.resolved(frame).body, cancel)
                .is_err()
            {
                self.debugger = Some(controller);
                return Err(Fault::Cancelled);
            }
        }
        // Trap synchronization assigns stack identities even to a child whose
        // capture conversion failed before its first instruction boundary.
        let unpublished = count.saturating_sub(controller.published_depth());
        let result = if let Some(code) = trap {
            controller
                .sync_frames(count)
                .map(|()| controller.trap(site, code))
                .map_err(|_| Fault::AllocationFailure)
        } else {
            controller
                .before_instruction(
                    site,
                    count,
                    cancel,
                    |expr| expr.condition(self, 0, policy),
                    |template| template.evaluate(self, 0, policy),
                )
                .map_err(|_| Fault::Cancelled)
        };
        self.debugger = Some(controller);
        if let Some(stop) = result? {
            let inspection = Inspection::new(
                stop.id,
                stop.thread,
                trap.is_some(),
                unpublished,
                stop.policy,
                &stop.interrupt,
            );
            let request = stop
                .serve(
                    cancel,
                    &mut (&mut *self, inspection),
                    |(exec, inspection), query| inspection.prepare(exec, query),
                    |(exec, inspection), prepared| prepared.finish(exec, inspection),
                )
                .map_err(|_| Fault::Cancelled)?;
            self.debugger
                .as_mut()
                .expect("listening activation")
                .resumed(request);
        }
        Ok(())
    }
}

pub(crate) type Observer<'a> = dyn FnMut(&mut DebugPoint<'_, '_>) + 'a;

pub(super) struct DebugDispatch<'a, 'observer> {
    pub(super) root: &'a TaskHandle,
    pub(super) observer: &'a mut Observer<'observer>,
}

impl DebugDispatch<'_, '_> {
    pub(super) fn observe(&mut self, execution: &mut Execution<'_>, opcode: Opcode) {
        (self.observer)(&mut DebugPoint {
            root: self.root,
            execution,
            opcode,
        });
    }
}

/// A read-only view of the observed root's stack before an executable instruction.
/// Older frames still point at the call or await that admitted their callee.
pub struct DebugPoint<'a, 'execution> {
    root: &'a TaskHandle,
    execution: &'a mut Execution<'execution>,
    opcode: Opcode,
}

/// Borrowed executable coordinates. Image and body must be used together;
/// a dense body index or source URI alone is not a reload-stable identity.
pub struct DebugSite<'a> {
    pub image_id: u64,
    pub epoch: u64,
    pub(crate) body: BodyIndex,
    pub function: &'a ConcreteFunctionIdentity,
    pub pc: usize,
    pub origin: Option<&'a Origin>,
}

impl DebugSite<'_> {
    /// Dense body address within `image_id`, not a live call handle.
    pub fn body_index(&self) -> u32 {
        self.body.index()
    }
}

/// A debugger target borrowed from a host-owned task or entry. It cannot
/// submit, resume, or cancel work and does not expose the scheduler handle.
#[derive(Clone, Copy)]
pub struct DebugTarget<'a>(&'a TaskHandle);

impl<'a> DebugTarget<'a> {
    pub(crate) fn new(handle: &'a TaskHandle) -> Self {
        Self(handle)
    }

    pub(crate) fn handle(self) -> &'a TaskHandle {
        self.0
    }
}

impl DebugPoint<'_, '_> {
    pub fn is_for(&self, root: DebugTarget<'_>) -> bool {
        self.root.same_task(root.handle())
    }

    pub fn frame_count(&self) -> usize {
        self.execution.scratch.frames.len()
    }

    /// Primary Compact operation at this site, before link-time specialization.
    pub fn opcode(&self) -> Opcode {
        self.opcode
    }

    /// Depth zero is the innermost frame. This lookup does not allocate.
    pub fn site(&self, depth: usize) -> Option<DebugSite<'_>> {
        let frame = self.frame(depth)?;
        let lease = self.execution.resolved(frame);
        let body = lease.function();
        let pc = body.word_pc(frame.pc);
        Some(DebugSite {
            image_id: body.symbols.image.image_id,
            epoch: body.symbols.image.epoch,
            body: lease.body.local(),
            function: &body.symbols.function,
            pc,
            origin: body.symbols.origin(pc),
        })
    }

    /// Resolve this frame's exact origin, including deferred diagnostic maps.
    /// Cancellation permits retry; a missing frame or mapping returns `Ok(None)`.
    pub fn resolve_origin(
        &self,
        depth: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<&Origin>, Cancelled> {
        let Some(frame) = self.frame(depth) else {
            return Ok(None);
        };
        let body = self.execution.body(frame);
        body.symbols.resolve_origin(body.word_pc(frame.pc), cancel)
    }

    /// Request an owned location to keep after the drive.
    pub fn location(&self, depth: usize) -> Option<Location> {
        let frame = self.frame(depth)?;
        Some(Location::frame(self.execution.resolved(frame), frame))
    }

    /// Capture a verified local of this frame, without borrowing its storage.
    pub fn watch(&mut self, depth: usize, name: &str) -> Result<WatchValue, ExecutionError> {
        self.capture_watch(depth, name).map_err(Into::into)
    }

    fn capture_watch(&mut self, depth: usize, name: &str) -> Result<WatchValue, Fault> {
        let Some(frame) = self.frame(depth) else {
            return Ok(WatchValue::UNAVAILABLE);
        };
        let Some((local, binding)) = binding(self.execution.body(frame), frame, name) else {
            return Ok(WatchValue::UNAVAILABLE);
        };
        // A Cell root is not a root of its payload type.
        let SlotType::Value(ty) = &binding.storage else {
            return Ok(WatchValue::UNAVAILABLE);
        };
        let slot = usize::from(local.slot);
        let ty = ty.clone();
        match local.bank {
            SlotBank::Scalar => Ok(WatchValue::scalar_value(
                ty,
                self.execution.scratch.scalars[frame.scalar_base as usize + slot],
            )),
            SlotBank::Ref => {
                let value = if let Some(home) = self
                    .execution
                    .body(frame)
                    .values
                    .as_ref()
                    .and_then(|map| map.home(slot))
                {
                    let layout = Arc::clone(&home.layout);
                    let start = frame.absolute(home.start);
                    let scratch = &self.execution.scratch;
                    let load =
                        || Snapshot::load(start, layout.width, &scratch.refs, &scratch.scalars);
                    let bytes = load().charge(self.execution.heap, &layout)?;
                    // SAFETY: debug dispatch publishes all frames before observation.
                    // Keep the entire initialized bank, including watch-only edges.
                    unsafe { poll_heap(self.execution.heap, &scratch.refs, bytes) }?;
                    load().pack(
                        self.execution.heap,
                        &layout,
                        self.execution.resolved(frame).descriptors.epoch(),
                    )?
                } else {
                    self.execution.scratch.refs[frame.ref_base as usize + slot]
                };
                if value.is_null()
                    || !self
                        .execution
                        .check_parkable(slice::from_ref(&value), true)?
                {
                    return Ok(WatchValue::UNAVAILABLE);
                }
                // SAFETY: verified locals refer to the active root's live banks.
                // No script or collection can run before this registration.
                Ok(WatchValue::reference(ty, unsafe {
                    self.execution.heap.root(value)
                }?))
            }
        }
    }

    fn frame(&self, depth: usize) -> Option<CallFrame> {
        self.execution
            .scratch
            .frames
            .iter()
            .rev()
            .nth(depth)
            .copied()
    }
}

/// Only the exact verified interval participates in Watch. Descriptive
/// lexical depth cannot disambiguate simultaneous homes for the same name.
pub(super) fn binding<'a>(
    body: &'a PreparedFunc,
    frame: CallFrame,
    name: &str,
) -> Option<(&'a DebugLocal, &'a WatchType)> {
    let word = body.word_pc(frame.pc) as u32;
    let mut matches = body
        .debug_locals()
        .iter()
        .enumerate()
        .filter(|(_, local)| local.name == name && local.pcs.contains(&word));
    let (index, local) = matches.next()?;
    let ty = body.debug_local_type(index);
    matches
        .all(|(_, other)| (other.bank, other.slot) == (local.bank, local.slot))
        .then_some((local, ty))
}

/// Owned observation of one verified local. A managed value retains its
/// actor lease, not a borrow of a frame or a snapshot of mutable contents.
pub struct WatchValue(Option<(Ty, Value)>);

impl WatchValue {
    pub(super) const UNAVAILABLE: Self = Self(None);

    pub(super) fn scalar_value(ty: Ty, bits: u64) -> Self {
        let value = if matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit)) {
            Value::Unit
        } else {
            Value::Scalar(bits)
        };
        Self(Some((ty, value)))
    }

    pub(super) fn reference(ty: Ty, root: Root) -> Self {
        Self(Some((ty.clone(), Value::Ref(TypedRoot { ty, root }))))
    }

    pub(crate) fn observed(&self) -> Option<(&Ty, &Value)> {
        self.0.as_ref().map(|(ty, value)| (ty, value))
    }

    pub(crate) fn root(&self) -> Option<&TypedRoot> {
        match self.observed()?.1 {
            Value::Ref(root) => Some(root),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub enum StepMode {
    Into,
    Over { frame_count: usize },
    Out { frame_count: usize },
}

/// A one-shot request applied to subsequent observations of one root. The
/// caller owns it across drives; unrelated roots cannot consume the request.
pub struct Step<'a> {
    root: DebugTarget<'a>,
    pending: Option<StepMode>,
}

impl<'a> Step<'a> {
    pub fn new(root: DebugTarget<'a>, mode: StepMode) -> Self {
        Self {
            root,
            pending: Some(mode),
        }
    }

    /// Consume the request at the first matching observation; does not pause execution.
    pub fn observe(&mut self, point: &DebugPoint<'_, '_>) -> bool {
        if !point.is_for(self.root) {
            return false;
        }
        let reached = match self.pending {
            None => false,
            Some(StepMode::Into) => true,
            Some(StepMode::Over { frame_count }) => point.frame_count() <= frame_count,
            Some(StepMode::Out { frame_count }) => point.frame_count() < frame_count,
        };
        if reached {
            self.pending = None;
        }
        reached
    }
}
