use std::{slice, sync::Arc};

use kagari_bytecode::word::{
    Opcode,
    read::{Dispatch, PreparedInstruction},
};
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
                let counts = lease
                    .body(index)
                    .and_then(|body| body.closure_captures)
                    .expect("linked capture layout");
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
        self.check_parkable(&self.scratch.refs[ref_start..ref_start + refs], false)?;
        // SAFETY: the verifier checks the exact capture carriers in these
        // outgoing windows. Allocation does not collect or change the banks.
        let object = unsafe {
            self.heap.alloc_callable(
                target,
                &self.scratch.refs[ref_start..ref_start + refs],
                &self.scratch.scalars[scalar_start..scalar_start + scalars],
            )?
        };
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
        call.enter(self.scratch);
        Ok(())
    }

    pub(super) fn cell(
        &mut self,
        frame: CallFrame,
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let ref_base = frame.ref_base as usize;
        let cell = ref_base + instruction.a() as usize;
        let value = instruction.b();
        let reference = ref_base + value as usize;
        let scalar = frame.scalar_base as usize + value as usize;
        // The linked group changes only the payload. All closures retain
        // the same Cell edge, including frames from an earlier publication.
        let grouped = instruction.dispatch == Dispatch::GroupCell;
        let width = if grouped { instruction.c() as usize } else { 1 };
        match instruction.opcode() {
            Opcode::MakeCellRef if !grouped => {
                self.poll_tail([1, 0])?;
                let payload = self.scratch.refs[reference];
                self.check_parkable(slice::from_ref(&payload), false)?;
                // SAFETY: the exact payload is live in the verified ref local.
                self.scratch.refs[cell] = unsafe { self.heap.alloc(0, &[payload], &[]) }?;
            }
            Opcode::MakeCellScalar | Opcode::MakeCellRef => {
                self.poll_tail([0, width])?;
                self.scratch.refs[cell] = self
                    .heap
                    .alloc_leaf(0, &self.scratch.scalars[scalar..scalar + width])?;
            }
            Opcode::ReadCellRef if !grouped => {
                // SAFETY: verification distinguishes the cell from its payload.
                let refs = unsafe { self.heap.refs(self.scratch.refs[cell]) }?;
                self.scratch.refs[reference] = *refs.first().ok_or(GcError::InvalidIndex)?;
            }
            Opcode::ReadCellScalar | Opcode::ReadCellRef => {
                // SAFETY: the cell is a live, exact scalar carrier.
                let scalars = unsafe { self.heap.scalars(self.scratch.refs[cell]) }?;
                let words = scalars.get(..width).ok_or(GcError::InvalidIndex)?;
                self.scratch.scalars[scalar..scalar + width].copy_from_slice(words);
            }
            Opcode::WriteCellRef if !grouped => {
                self.check_parkable(slice::from_ref(&self.scratch.refs[reference]), false)?;
                // SAFETY: both operands are verified live; the STW heap stores
                // the same-heap edge without collecting or reentering.
                unsafe {
                    self.heap
                        .set_ref(self.scratch.refs[cell], 0, self.scratch.refs[reference])
                }?;
            }
            Opcode::WriteCellScalar | Opcode::WriteCellRef => {
                // SAFETY: the live cell and disjoint frame words match the
                // same verified payload. A store cannot collect or reenter.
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
        CallPrefix::Closure(captures)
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
