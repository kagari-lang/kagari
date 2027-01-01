use std::{ops::ControlFlow, ptr, slice};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, read::PreparedInstruction};
use kagari_exec::ids::FunctionRef;
use kagari_types::{callable::Signature, ty::TyKind};

use crate::{
    code::{BodyIndex, ClosureTarget, PreparedFunc, Revision, Selection},
    heap::{
        GcError, GcHeap, GcSlot,
        callables::{Callable, CallerSlot},
    },
};

use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, ReturnTo, TypedRoot, Value, Vm,
    aggregate::value::Components,
    call::{CallHandoff, CallPrefix, Captures, ScriptCall},
    check_execution_cancel,
    frame::value::Value as Snapshot,
    scratch::Registers,
};

struct CallbackEntry<'image> {
    index: BodyIndex,
    prepared: Option<&'image PreparedFunc>,
    retained: Option<Selection>,
    captures: Option<GcSlot>,
}

impl<'image> ResolvedClosure<'image, '_> {
    fn admit(self, receiver: GcSlot) -> CallbackEntry<'image> {
        match self {
            Self::Active(index, body) => CallbackEntry {
                index,
                prepared: Some(body),
                retained: None,
                captures: body.closure_captures.is_some().then_some(receiver),
            },
            Self::Retained(lease) => CallbackEntry {
                index: lease.body.local(),
                prepared: None,
                retained: Some(lease.clone()),
                captures: Some(receiver),
            },
        }
    }
}

// Resolve after conversion. No collection occurs between this lookup and
// copying the capture banks. Never carry a heap table borrow into execution.
fn resolve_callback<'image, 'heap>(
    image: &'image Revision,
    heap: &'heap GcHeap,
    callback: &TypedRoot,
) -> Result<(ResolvedClosure<'image, 'heap>, GcSlot), Fault> {
    let receiver = heap.root_slot(callback.root())?;
    let TyKind::Function { params, result } = callback.ty().kind() else {
        return Err(Fault::InvalidCallable);
    };
    // SAFETY: the actor's root slab just resolved this live function value.
    let target = unsafe {
        resolve_closure(image, heap, receiver, None, |signature| {
            signature.params == *params && signature.result == **result
        })
    }?;
    Ok((target, receiver))
}

impl CallbackEntry<'_> {
    fn reenter(
        self,
        execution: &mut Execution<'_>,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        execution.reenter_admitted(
            (self.index, self.prepared),
            self.retained,
            self.captures,
            arguments,
        )
    }
}

impl Vm {
    pub(crate) fn run_callback(
        &mut self,
        callback: &TypedRoot,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        self.with_prepared(
            cancel,
            |image, heap| {
                let (target, receiver) = match resolve_callback(image, heap, callback) {
                    Ok(resolved) => resolved,
                    Err(fault) => return ControlFlow::Break(Err(fault.into())),
                };
                let (body, images) = match target {
                    ResolvedClosure::Active(_, body) => (body, 0),
                    ResolvedClosure::Retained(lease) => (lease.body.function(), 1),
                };
                ControlFlow::Continue((body.frame_extent(false), images, target.admit(receiver)))
            },
            |execution, entry| {
                execution.run_outer(
                    entry.index,
                    entry.prepared,
                    entry.retained,
                    entry.captures,
                    arguments,
                )
            },
        )
    }
}

impl<'image> Execution<'image> {
    pub(super) fn reenter_callback(
        &mut self,
        callback: &TypedRoot,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.check_cancel()?;
        let (target, receiver) = resolve_callback(self.image, self.heap, callback)?;
        target.admit(receiver).reenter(self, arguments)
    }

    /// # Safety
    /// `receiver` must be a live, function-typed argument rooted below the
    /// nested frame, in this execution's heap and lineage.
    pub(super) unsafe fn reenter(
        &mut self,
        receiver: GcSlot,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.check_cancel()?;
        // SAFETY: the outer outgoing bank still roots this Native argument.
        let target = unsafe { resolve_closure(self.image, self.heap, receiver, None, |_| true) }?;
        target.admit(receiver).reenter(self, arguments)
    }

    pub(super) fn make_closure(
        &mut self,
        frame: CallFrame,
        dst: u32,
        bases: [u32; 2],
        target: ClosureTarget,
    ) -> Result<(), Fault> {
        self.construct_closure::<true>(frame, dst, bases, target)
    }

    pub(super) fn construct_closure<const POLL: bool>(
        &mut self,
        frame: CallFrame,
        dst: u32,
        bases: [u32; 2],
        target: ClosureTarget,
    ) -> Result<(), Fault> {
        let retained;
        let mut stored = None;
        let (target, [refs, scalars]) = match target {
            ClosureTarget::Named(slot) => (Callable::Named(slot), [0, 0]),
            ClosureTarget::Exact(index) => {
                retained = self.resolved(frame).child(index);
                let lease = &retained;
                let body = lease.body.function();
                let counts = body.closure_captures.expect("linked capture layout");
                if !frame.native_window() {
                    stored = body.stored_captures();
                }
                (Callable::Generated(lease), counts)
            }
        };
        // Named callables store the function index instead of capture tails.
        let stored_scalars = if matches!(target, Callable::Named(_)) {
            1
        } else {
            scalars
        };
        if POLL {
            self.poll_tail([refs, stored_scalars])?;
        }
        let ref_start = frame.ref_base as usize + bases[0] as usize;
        let scalar_start = frame.scalar_base as usize + bases[1] as usize;
        let roots = &self.scratch.refs[ref_start..ref_start + refs];
        let mut words = Vec::new();
        let scalars = if let Some((prefix, at, layouts)) = stored {
            // A VM constructor supplies one slot per capture. Encode only
            // the immutable tail, leaving every source live until publication.
            let all = &self.scratch.refs[ref_start..ref_start + prefix + layouts.len()];
            let mut edges = Vec::new();
            edges
                .try_reserve_exact(refs)
                .map_err(|_| Fault::AllocationFailure)?;
            edges.extend_from_slice(&all[..prefix]);
            words
                .try_reserve_exact(scalars)
                .map_err(|_| Fault::AllocationFailure)?;
            words.extend_from_slice(&self.scratch.scalars[scalar_start..scalar_start + at]);
            for (i, (&layout, &input)) in layouts.iter().zip(&all[prefix..]).enumerate() {
                self.check_cancel()?;
                let parts = if input.is_null() {
                    let map = self
                        .body(frame)
                        .values
                        .as_ref()
                        .ok_or(Fault::InvalidCallable)?;
                    let stage = map.stage(bases[0] as usize + prefix + i);
                    let start = frame.absolute(stage.start);
                    Components::read(layout, &self.scratch.scalars[start.scalars..], || {
                        self.scratch.refs[start.roots]
                    })
                    .ok_or(Fault::InvalidCallable)?
                } else {
                    self.components(layout, input)?
                };
                if let Some(root) = parts.root {
                    edges.push(root);
                }
                words.extend_from_slice(parts.words.as_slice());
            }
            if [edges.len(), words.len()] != [refs, scalars] {
                return Err(Fault::InvalidCallable);
            }
            self.check_parkable(&edges, false)?;
            // SAFETY: all original inputs still root their component edges,
            // and allocation cannot collect after the poll above.
            let object = unsafe { self.heap.alloc_callable(target, &edges, &words) }?;
            self.publish_tail(frame, dst, object);
            return Ok(());
        } else {
            self.check_parkable(roots, false)?;
            &self.scratch.scalars[scalar_start..scalar_start + scalars]
        };
        // SAFETY: the verifier checks the exact capture carriers in these
        // outgoing windows. Allocation does not collect or change the banks.
        let object = unsafe { self.heap.alloc_callable(target, roots, scalars)? };
        self.publish_tail(frame, dst, object);
        Ok(())
    }

    /// Reuse the verified constructor or the receiver's exact-image
    /// signature proof. A retained receiver still needs full resolution.
    #[inline]
    fn active_closure(
        image: &'image Revision,
        heap: &GcHeap,
        caller_body: &PreparedFunc,
        caller: CallFrame,
        instruction: &PreparedInstruction,
        receiver: GcSlot,
    ) -> Option<(BodyIndex, &'image PreparedFunc)> {
        if caller.image != 0 {
            return None;
        }
        let site = CallerSlot {
            caller: caller.body,
            source: instruction.a(),
        };
        let exact = caller_body.closure_site(site.source).exact;
        // SAFETY: this verified caller roots the receiver through handoff.
        // Its unique constructor already establishes the signature.
        let receiver = unsafe {
            heap.active_callable(receiver, image.image_id(), site, |selection| {
                let body = selection.body.function();
                if let Some(index) = exact {
                    selection.body.local() == index
                } else {
                    body.closure_captures.is_some()
                        && matches_slot(caller_body, site.source, &body.signature)
                }
            })
        }?;
        match receiver {
            Callable::Named(slot) => named(image, slot, |signature| {
                matches_slot(caller_body, site.source, signature)
            }),
            Callable::Generated(selection) => active_generated(image, selection, Some(caller_body)),
        }
    }

    /// Stay in the interpreter only when the exact active target has no native entry.
    #[inline(never)]
    pub(super) fn try_call_active_closure(
        &mut self,
        caller_body: &PreparedFunc,
        instruction: &PreparedInstruction,
        native_enabled: bool,
    ) -> Result<Option<&'image PreparedFunc>, Fault> {
        let caller = *self.scratch.frames.last().expect("active caller");
        let receiver = self.scratch.refs[caller.ref_base as usize + instruction.a() as usize];
        let Some((index, body)) = Self::active_closure(
            self.image,
            self.heap,
            caller_body,
            caller,
            instruction,
            receiver,
        ) else {
            return Ok(None);
        };
        if native_enabled && self.select_native_entry(None, index, body).is_some() {
            return Ok(None);
        }
        if body.stored_captures().is_some() || caller_body.needs_transfer(body) {
            return Ok(None);
        }
        let Ok(prefix) = capture_prefix(self.heap, receiver, body) else {
            return Ok(None);
        };
        let Some(entered) =
            CallHandoff::new(caller_body, caller, [instruction.b(), instruction.c()])
                .try_enter_active(
                    self.scratch,
                    ScriptCall {
                        index,
                        body,
                        retained: None,
                        prefix,
                    },
                    instruction
                        .extension()
                        .closure_result()
                        .expect("verified closure result"),
                    caller_body,
                )
        else {
            return Ok(None);
        };
        self.scratch
            .registers(entered)
            .import_inputs(self.heap, body)?;
        Ok(Some(body))
    }

    #[inline(never)]
    pub(super) fn call_closure(
        &mut self,
        caller_body: &PreparedFunc,
        instruction: &PreparedInstruction,
        from_native: bool,
    ) -> Result<(), Fault> {
        let caller = *self.scratch.frames.last().expect("active caller");
        let receiver = self.scratch.refs[caller.ref_base as usize + instruction.a() as usize];
        let (frame, stored) = self
            .enter_closure(caller, caller_body, instruction, receiver, from_native)
            .inspect_err(|_| {
                // The caller still owns the receiver and arguments. Its
                // suspended mask becomes valid only after handoff.
                self.publish_pc(caller.pc);
            })?;
        if stored {
            self.materialize_captures(frame, receiver)?;
        }
        Ok(())
    }

    /// On error the caller is still current. Once admitted, capture
    /// conversion and its faults belong to the child's entry PC.
    fn enter_closure(
        &mut self,
        caller: CallFrame,
        caller_body: &PreparedFunc,
        instruction: &PreparedInstruction,
        receiver: GcSlot,
        from_native: bool,
    ) -> Result<(CallFrame, bool), Fault> {
        let target = if from_native
            && let Some((index, body)) = Self::active_closure(
                self.image,
                self.heap,
                caller_body,
                caller,
                instruction,
                receiver,
            ) {
            ResolvedClosure::Active(index, body)
        } else {
            // SAFETY: the caller keeps the receiver live through admission and handoff.
            unsafe {
                resolve_closure(
                    self.image,
                    self.heap,
                    receiver,
                    Some(caller_body),
                    |signature| matches_slot(caller_body, instruction.a(), signature),
                )
            }?
        };
        let result = instruction
            .extension()
            .closure_result()
            .expect("verified closure result");
        let selected;
        let (index, body, retained) = match target {
            ResolvedClosure::Active(index, body) => (index, body, None),
            ResolvedClosure::Retained(lease) => {
                // Conversion may collect and invalidate the heap table loan.
                selected = lease.clone();
                (
                    selected.body.local(),
                    selected.body.function(),
                    Some(&selected),
                )
            }
        };
        if caller_body.needs_transfer(body) {
            let prefix = body.closure_captures.map_or(0, |counts| counts[0]);
            self.prepare_arguments(caller, caller_body, Some(body), instruction.b(), prefix)?;
        }
        let call = CallHandoff::new(caller_body, caller, [instruction.b(), instruction.c()])
            .reserve(
                self.scratch,
                ScriptCall {
                    index,
                    body,
                    prefix: capture_prefix(self.heap, receiver, body)?,
                    retained: retained.cloned(),
                },
                ReturnTo::Caller(result),
                self.limits,
            )?;
        self.check_reserved_call_stack(&call, body, from_native)?;
        Ok((
            call.enter(self.scratch, Some(caller_body), body),
            body.stored_captures().is_some(),
        ))
    }

    /// Entry has already rooted the physical reference prefix, including
    /// any mixed captures. Copy scalar bits before the first allocation.
    pub(super) fn materialize_captures(
        &mut self,
        frame: CallFrame,
        receiver: GcSlot,
    ) -> Result<(), Fault> {
        let lease = frame.resolve(&self.image.code, &self.scratch.images);
        let body = lease.function();
        let Some((prefix, at, layouts)) = body.stored_captures() else {
            return Ok(());
        };
        // SAFETY: no collection has intervened since callable admission.
        // The physical root prefix is live throughout. Consume the borrowed
        // scalar tail before any conversion that could trigger a collection.
        let mut source = unsafe { self.heap.scalars(receiver) }?
            .get(at..)
            .ok_or(Fault::InvalidCallable)?;
        let mut managed = Vec::new();
        for (i, &shape) in layouts.iter().enumerate() {
            check_execution_cancel(self.cancel)?;
            let slot = prefix + i;
            let cell = frame.ref_base as usize + slot;
            let parts = Components::read(shape, source, || self.scratch.refs[cell])
                .ok_or(Fault::InvalidCallable)?;
            let words = parts.words.as_slice();
            if let Some(home) = body.values.as_ref().and_then(|map| map.home(slot)) {
                // Both layouts right-align data after their discriminants.
                let width = home.layout.width;
                if usize::from(width.scalars) != words.len()
                    || width.roots != u8::from(parts.root.is_some())
                {
                    return Err(Fault::InvalidCallable);
                }
                let mut value = Snapshot::EMPTY;
                value.scalars[..words.len()].copy_from_slice(words);
                value.roots[0] = parts.root.unwrap_or(GcSlot::NULL);
                value.store(
                    frame.absolute(home.start),
                    width,
                    &mut Registers {
                        refs: &mut self.scratch.refs,
                        scalars: &mut self.scratch.scalars,
                    },
                );
                self.scratch.refs[cell] = GcSlot::NULL;
            } else {
                managed
                    .try_reserve(1)
                    .map_err(|_| Fault::AllocationFailure)?;
                managed.push((cell, shape, parts));
            }
            source = &source[words.len()..];
        }
        if !source.is_empty() {
            return Err(Fault::InvalidCallable);
        }
        for (cell, shape, parts) in managed {
            self.scratch.refs[cell] = self.materialize(shape, parts)?;
        }
        Ok(())
    }

    pub(super) fn cell(
        &mut self,
        frame: CallFrame,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let ref_base = frame.ref_base as usize;
        let cell = ref_base + instruction.a() as usize;
        let reference = ref_base + instruction.b() as usize;
        let body = self.body(frame);
        if let Some(storage) = body.cell_storage(frame.pc) {
            let home = body
                .values
                .as_ref()
                .and_then(|map| map.home(instruction.b() as usize))
                .ok_or(Fault::InvalidAggregateLayout)?;
            let width = home.layout.width;
            if width.roots != 0 || usize::from(width.scalars) != storage.width() {
                return Err(Fault::InvalidAggregateLayout);
            }
            return self.scalar_cell(frame, instruction, home.start.scalars, storage.width());
        }
        match instruction.opcode() {
            Opcode::MakeCellRef => {
                self.poll_tail([1, 0])?;
                let payload = self.scratch.refs[reference];
                self.check_parkable(slice::from_ref(&payload), false)?;
                // SAFETY: the exact payload is live in the verified ref local.
                self.scratch.refs[cell] = unsafe { self.heap.alloc(0, &[payload], &[]) }?;
            }
            Opcode::ReadCellRef => {
                // SAFETY: verification distinguishes the cell from its payload.
                let refs = unsafe { self.heap.refs(self.scratch.refs[cell]) }?;
                self.scratch.refs[reference] = *refs.first().ok_or(GcError::InvalidIndex)?;
            }
            Opcode::WriteCellRef => {
                self.check_parkable(slice::from_ref(&self.scratch.refs[reference]), false)?;
                // SAFETY: both operands are verified live in this heap.
                unsafe {
                    self.heap
                        .set_ref(self.scratch.refs[cell], 0, self.scratch.refs[reference])
                }?;
            }
            _ => return self.scalar_cell(frame, instruction, instruction.b() as usize, 1),
        }
        Ok(())
    }

    pub(super) fn scalar_cell(
        &mut self,
        frame: CallFrame,
        instruction: &PreparedInstruction,
        home: usize,
        width: usize,
    ) -> Result<(), Fault> {
        let cell = frame.ref_base as usize + instruction.a() as usize;
        let scalar = frame.scalar_base as usize + home;
        match instruction.opcode() {
            Opcode::MakeCellScalar | Opcode::MakeCellRef => {
                self.poll_tail([0, width])?;
                self.scratch.refs[cell] = self
                    .heap
                    .alloc_leaf(0, &self.scratch.scalars[scalar..scalar + width])?;
            }
            Opcode::ReadCellScalar | Opcode::ReadCellRef => {
                // SAFETY: the cell is a live, exact scalar carrier.
                let scalars = unsafe { self.heap.scalars(self.scratch.refs[cell]) }?;
                let words = scalars.get(..width).ok_or(GcError::InvalidIndex)?;
                self.scratch.scalars[scalar..scalar + width].copy_from_slice(words);
            }
            Opcode::WriteCellScalar | Opcode::WriteCellRef => {
                // SAFETY: storing disjoint frame words cannot collect or reenter.
                unsafe {
                    self.heap.set_scalars(
                        self.scratch.refs[cell],
                        0,
                        &self.scratch.scalars[scalar..scalar + width],
                    )
                }?;
            }
            _ => unreachable!("linked cell operation"),
        }
        Ok(())
    }
}

fn matches_slot(caller: &PreparedFunc, source: u32, signature: &Signature) -> bool {
    let TyKind::Function { params, result } = caller.closure_site(source).ty.kind() else {
        unreachable!("verified closure receiver type");
    };
    signature.params == *params && signature.result == **result
}

fn capture_prefix<'a>(
    heap: &'a GcHeap,
    receiver: GcSlot,
    body: &PreparedFunc,
) -> Result<CallPrefix<'a>, Fault> {
    let prefix = if let Some(counts) = body.closure_captures {
        // SAFETY: the same immutable tails remain rooted by the receiver.
        let captures = unsafe {
            Captures {
                refs: heap.refs(receiver)?,
                scalars: heap.scalars(receiver)?,
            }
        };
        if [captures.refs.len(), captures.scalars.len()] != counts {
            return Err(Fault::InvalidCallable);
        }
        let at = body
            .stored_captures()
            .map_or(captures.scalars.len(), |(_, at, _)| at);
        CallPrefix::Closure(Captures {
            refs: captures.refs,
            scalars: &captures.scalars[..at],
        })
    } else {
        CallPrefix::None
    };
    Ok(prefix)
}

pub(super) enum ResolvedClosure<'image, 'heap> {
    Active(BodyIndex, &'image PreparedFunc),
    Retained(&'heap Selection),
}

fn named(
    image: &Revision,
    slot: FunctionRef,
    matches_signature: impl FnOnce(&Signature) -> bool,
) -> Option<(BodyIndex, &PreparedFunc)> {
    let (index, body) = image.code.direct_target(slot)?;
    (body.closure_captures.is_none() && matches_signature(&body.signature)).then_some((index, body))
}

/// The same address can name a different definition after publication.
/// Borrow only from the adopted root, never from the heap table across entry.
#[inline]
fn active_generated<'image>(
    image: &'image Revision,
    selection: &Selection,
    caller: Option<&PreparedFunc>,
) -> Option<(BodyIndex, &'image PreparedFunc)> {
    if selection.image_id() != image.image_id() {
        return None;
    }
    let selected = selection.body.function();
    let index = selected.active_index();
    let body = image.code.body(index)?;
    (ptr::eq(selected, body) && !caller.is_some_and(|from| from.needs_transfer(body)))
        .then_some((index, body))
}

/// # Safety
/// The receiver must be a live slot from this heap.
pub(super) unsafe fn resolve_closure<'image, 'heap>(
    image: &'image Revision,
    heap: &'heap GcHeap,
    receiver: GcSlot,
    caller: Option<&PreparedFunc>,
    matches_signature: impl FnOnce(&Signature) -> bool,
) -> Result<ResolvedClosure<'image, 'heap>, Fault> {
    // SAFETY: the receiver is live and this lookup cannot collect.
    let target = unsafe { heap.callable(receiver) }.ok_or(Fault::InvalidCallable)?;
    match target {
        Callable::Named(slot) => named(image, slot, matches_signature)
            .map(|(index, body)| ResolvedClosure::Active(index, body))
            .ok_or(Fault::InvalidCallable),
        Callable::Generated(selection) => {
            let body = selection.body.function();
            if selection.descriptors.lineage_id() != image.code.lineage_id()
                || body.closure_captures.is_none()
                || !matches_signature(&body.signature)
            {
                return Err(Fault::InvalidCallable);
            }
            Ok(match active_generated(image, selection, caller) {
                Some((index, body)) => ResolvedClosure::Active(index, body),
                None => ResolvedClosure::Retained(selection),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::word::Operands;
    use kagari_exec::abi::representation::SlotType;
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use crate::{
        code::{
            Published,
            tests::{add_body, emit, empty_product, verify},
        },
        vm::{RuntimeLimits, Vm},
    };

    use super::*;

    #[test]
    fn make_closure_collects_under_quota_only_reclaimable_pressure() {
        let cancel = CancellationToken::default();
        let mut draft = empty_product("closure-quota");
        let unit = Ty::builtin(BuiltinType::Unit);
        let target = add_body(&mut draft, "target", unit.clone());
        let body = &mut draft.functions[target];
        body.refs.push(SlotType::Value(Ty::new(TyKind::Function {
            params: vec![],
            result: Box::new(unit),
        })));
        emit(body, Opcode::ReturnUnit, Operands::None);
        let identity = body.identity.clone();
        let staged = Published::link(verify(draft), &cancel).unwrap();
        let target = staged.function_ref(&identity).unwrap();
        let make = |vm: &mut Vm| {
            vm.with_execution([1, 0], &cancel, |execution| {
                execution.enter(target, &[])?;
                let frame = *execution.scratch.frames.last().unwrap();
                execution.make_closure(frame, 0, [0, 0], ClosureTarget::Named(target))?;
                let slot = execution.scratch.refs[0];
                // SAFETY: this is the callable just published to the live frame.
                assert!(matches!(unsafe { execution.heap.callable(slot) }, Some(Callable::Named(actual)) if actual == target));
                Ok::<_, Fault>(())
            })
        };

        // Calibrate the budget from a single leaf with one scalar. The exact
        // named closure must fit once that equally sized leaf is reclaimed.
        let max_heap_bytes = {
            let mut heap = GcHeap::new();
            heap.alloc_leaf(0, &[17]).unwrap();
            heap.live_bytes()
        };
        let mut vm = Vm::dedicated(
            staged.revision,
            RuntimeLimits {
                max_heap_bytes,
                ..RuntimeLimits::default()
            },
        );
        let ballast = vm.heap.alloc_leaf(0, &[17]).unwrap();
        // SAFETY: ballast was just allocated and no collection has intervened.
        let root = unsafe { vm.heap.root(ballast) }.unwrap();
        assert!(matches!(
            make(&mut vm),
            Err(Fault::Heap(GcError::LimitExceeded))
        ));
        assert_eq!(vm.heap.live_bytes(), max_heap_bytes);

        drop(root);
        make(&mut vm).unwrap();
        assert_eq!(vm.heap.live_bytes(), max_heap_bytes);
    }
}
