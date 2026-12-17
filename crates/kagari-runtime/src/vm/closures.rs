use std::{slice, sync::Arc};

use kagari_bytecode::word::{Opcode, read::PreparedInstruction};
use kagari_types::{callable::Signature, ty::TyKind};

use crate::{
    code::{BodyIndex, ClosureTarget, CodeLease, PreparedFunc, ProgramImage},
    heap::{
        GcError, GcHeap, GcSlot,
        callables::{Callable, CallerSlot},
    },
};

use super::{
    CallFrame, Execution, Fault, ReturnTo,
    aggregate::value::Components,
    call::{CallHandoff, CallPrefix, Captures, ScriptCall},
};

impl Execution<'_> {
    pub(super) fn make_closure(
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
                // The active image already outlives the allocation poll.
                let lease = if frame.image == 0 {
                    &self.image.code
                } else {
                    retained = Arc::clone(self.frame_lease(frame));
                    &retained
                };
                let body = lease.body(index).ok_or(Fault::InvalidCallable)?;
                let counts = body.closure_captures.expect("linked capture layout");
                if !frame.native_window() {
                    stored = body.stored_captures();
                }
                (Callable::Generated { lease, body: index }, counts)
            }
        };
        // Named callables store the function index instead of capture tails.
        let stored_scalars = if matches!(target, Callable::Named(_)) {
            1
        } else {
            scalars
        };
        self.poll_tail([refs, stored_scalars])?;
        let ref_start = frame.ref_base as usize + bases[0] as usize;
        let scalar_start = frame.scalar_base as usize + bases[1] as usize;
        let roots = &self.scratch.refs[ref_start..ref_start + refs];
        let mut words = Vec::new();
        let scalars = if let Some((prefix, at, layouts)) = stored {
            // A VM constructor supplies one slot per capture. Encode only
            // the immutable tail, leaving every source live until publication.
            let all = &self.scratch.refs[ref_start..ref_start + prefix + layouts.len()];
            self.check_parkable(all, false)?;
            let mut edges = Vec::new();
            edges
                .try_reserve_exact(refs)
                .map_err(|_| Fault::AllocationFailure)?;
            edges.extend_from_slice(&all[..prefix]);
            words
                .try_reserve_exact(scalars)
                .map_err(|_| Fault::AllocationFailure)?;
            words.extend_from_slice(&self.scratch.scalars[scalar_start..scalar_start + at]);
            for (&layout, &input) in layouts.iter().zip(&all[prefix..]) {
                self.check_cancel()?;
                let parts = self.components(layout, input)?;
                if let Some(root) = parts.root {
                    edges.push(root);
                }
                words.extend_from_slice(parts.words.as_slice());
            }
            if [edges.len(), words.len()] != [refs, scalars] {
                return Err(Fault::InvalidCallable);
            }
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
        &mut self,
        caller_body: &PreparedFunc,
        caller: CallFrame,
        instruction: &PreparedInstruction,
        receiver: GcSlot,
    ) -> Option<BodyIndex> {
        if caller.image != 0 {
            return None;
        }
        let site = CallerSlot {
            caller: caller.body,
            source: instruction.a(),
        };
        // A unique exact constructor in this active frame fixes the body.
        // Always read the current capture tails, even on a loop backedge.
        // SAFETY: this verified caller keeps the receiver rooted through
        // admission. A new proof requires the same checks as a retained call.
        caller_body
            .closure_site(instruction.a())
            .exact
            .or_else(|| unsafe {
                self.heap
                    .active_callable(receiver, self.image.image_id(), site, |target| {
                        check_callable(self.image, target, |signature| {
                            matches_slot(caller_body, site.source, signature)
                        })
                        .ok()
                        .map(|resolved| resolved.index)
                    })
            })
    }

    /// Stay in the interpreter only when the exact active target has no native entry.
    #[inline(never)]
    pub(super) fn try_call_active_closure(
        &mut self,
        caller_body: &PreparedFunc,
        instruction: &PreparedInstruction,
        native_enabled: bool,
    ) -> bool {
        let caller = *self.scratch.frames.last().expect("active caller");
        let receiver = self.scratch.refs[caller.ref_base as usize + instruction.a() as usize];
        let Some(index) = self.active_closure(caller_body, caller, instruction, receiver) else {
            return false;
        };
        if native_enabled && self.select_native_entry(&self.image.code, index).is_some() {
            return false;
        }
        let body = self
            .image
            .code
            .body(index)
            .expect("resolved active callable");
        if body.stored_captures().is_some() {
            return false;
        }
        let Ok(prefix) = capture_prefix(self.heap, receiver, body) else {
            return false;
        };
        CallHandoff::new(caller_body, caller, [instruction.b(), instruction.c()])
            .try_enter_active(
                self.scratch,
                self.heap,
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
            )
            .is_some()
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
        let frame = self
            .enter_closure(caller, caller_body, instruction, receiver, from_native)
            .inspect_err(|_| {
                // The caller still owns the receiver and arguments. Its
                // suspended mask becomes valid only after handoff.
                self.publish_pc(caller.pc);
            })?;
        self.materialize_captures(frame, receiver)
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
    ) -> Result<CallFrame, Fault> {
        let target = if from_native
            && let Some(index) = self.active_closure(caller_body, caller, instruction, receiver)
        {
            ResolvedClosure {
                index,
                body: self.image.code.body(index).ok_or(Fault::InvalidCallable)?,
                retained: None,
            }
        } else {
            // SAFETY: the caller keeps the receiver live through admission and handoff.
            unsafe {
                resolve_closure(self.image, self.heap, receiver, |signature| {
                    matches_slot(caller_body, instruction.a(), signature)
                })
            }?
        };
        let result = instruction
            .extension()
            .closure_result()
            .expect("verified closure result");
        let call = CallHandoff::new(caller_body, caller, [instruction.b(), instruction.c()])
            .reserve(
                self.scratch,
                ScriptCall {
                    index: target.index,
                    body: target.body,
                    retained: target.retained.cloned(),
                    prefix: capture_prefix(self.heap, receiver, target.body)?,
                },
                ReturnTo::Caller(result),
                self.limits,
            )?;
        self.check_reserved_call_stack(&call, from_native)?;
        Ok(call.enter(self.scratch))
    }

    /// Entry has already rooted the physical reference prefix, including
    /// any mixed captures. Copy scalar bits before the first allocation.
    pub(super) fn materialize_captures(
        &mut self,
        frame: CallFrame,
        receiver: GcSlot,
    ) -> Result<(), Fault> {
        if self.body(frame).stored_captures().is_none() {
            return Ok(());
        }
        let lease = self.frame_lease(frame).clone();
        let (prefix, at, layouts) = lease
            .body(frame.body)
            .and_then(PreparedFunc::stored_captures)
            .ok_or(Fault::InvalidCallable)?;
        // SAFETY: no collection has intervened since callable admission.
        let source = unsafe { self.heap.scalars(receiver) }?
            .get(at..)
            .ok_or(Fault::InvalidCallable)?;
        let mut copy = Vec::new();
        copy.try_reserve_exact(source.len())
            .map_err(|_| Fault::AllocationFailure)?;
        copy.extend_from_slice(source);
        let mut source = copy.as_slice();
        for (i, &layout) in layouts.iter().enumerate() {
            self.check_cancel()?;
            let dst = frame.ref_base as usize + prefix + i;
            let parts = Components::read(layout, source, || self.scratch.refs[dst])
                .ok_or(Fault::InvalidCallable)?;
            self.scratch.refs[dst] = self.materialize(layout, parts)?;
            source = &source[layout.width()..];
        }
        if !source.is_empty() {
            return Err(Fault::InvalidCallable);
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
        if let Some(layout) = self.body(frame).cell_storage(frame.pc) {
            // Closure aliases share a scalar heap cell. Only the value
            // crossing the heap boundary is encoded or materialized.
            match instruction.opcode() {
                Opcode::MakeCellRef => {
                    self.poll_tail([0, layout.width()])?;
                    let parts = self.components(layout, self.scratch.refs[reference])?;
                    self.scratch.refs[cell] = self.heap.alloc_leaf(0, parts.words.as_slice())?;
                }
                Opcode::ReadCellRef => {
                    // SAFETY: the verified live cell holds a complete leaf.
                    let words = unsafe { self.heap.scalars(self.scratch.refs[cell]) }?;
                    let parts = Components::read(layout, words, || GcSlot::NULL)
                        .ok_or(Fault::InvalidAggregateLayout)?;
                    self.scratch.refs[reference] = self.materialize(layout, parts)?;
                }
                Opcode::WriteCellRef => {
                    let parts = self.components(layout, self.scratch.refs[reference])?;
                    // SAFETY: validated leaf contents replace the tail without a poll.
                    unsafe {
                        self.heap
                            .set_scalars(self.scratch.refs[cell], 0, parts.words.as_slice())
                    }?;
                }
                _ => return Err(Fault::InvalidEntry),
            }
            return Ok(());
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
            _ => return self.scalar_cell(frame, instruction, instruction.b(), 1),
        }
        Ok(())
    }

    pub(super) fn scalar_cell(
        &mut self,
        frame: CallFrame,
        instruction: &PreparedInstruction,
        home: u32,
        width: usize,
    ) -> Result<(), Fault> {
        let cell = frame.ref_base as usize + instruction.a() as usize;
        let scalar = frame.scalar_base as usize + home as usize;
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

pub(super) struct ResolvedClosure<'a> {
    pub(super) index: BodyIndex,
    pub(super) body: &'a PreparedFunc,
    pub(super) retained: Option<&'a Arc<CodeLease>>,
}

/// # Safety
/// The receiver must be a live slot from this heap.
pub(super) unsafe fn resolve_closure<'a>(
    image: &'a ProgramImage,
    heap: &'a GcHeap,
    receiver: GcSlot,
    matches_signature: impl FnOnce(&Signature) -> bool,
) -> Result<ResolvedClosure<'a>, Fault> {
    // SAFETY: the receiver is live and this lookup cannot collect.
    let target = unsafe { heap.callable(receiver) }.ok_or(Fault::InvalidCallable)?;
    check_callable(image, target, matches_signature)
}

fn check_callable<'a>(
    image: &'a ProgramImage,
    target: Callable<&'a Arc<CodeLease>>,
    matches_signature: impl FnOnce(&Signature) -> bool,
) -> Result<ResolvedClosure<'a>, Fault> {
    let (owner, index, generated) = match target {
        Callable::Named(slot) => (
            &image.code,
            image.body_index(slot).ok_or(Fault::InvalidCallable)?,
            false,
        ),
        Callable::Generated { lease, body } => (lease, body, true),
    };
    let body = owner.body(index).ok_or(Fault::InvalidCallable)?;
    if owner.lineage_id() != image.code.lineage_id()
        || !matches_signature(&body.signature)
        || generated != body.closure_captures.is_some()
    {
        return Err(Fault::InvalidCallable);
    }
    Ok(ResolvedClosure {
        index,
        body,
        retained: (owner.image_id() != image.image_id()).then_some(owner),
    })
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::word::Operands;
    use kagari_exec::abi::representation::SlotType;
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use crate::{
        code::{
            StagedProgram,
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
        let staged = StagedProgram::link(verify(draft), &cancel).unwrap();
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
            staged.image,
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
