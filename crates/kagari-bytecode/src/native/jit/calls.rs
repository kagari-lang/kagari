//! Retain the verified wire call and its physical argument window.
use super::{Projection, scalar_receiver};
use crate::{
    program::CompactTarget, program::contract::BodyRole, verify::VerifiedCompactProgram,
    word::Operands,
};
use kagari_exec::{
    abi::representation::SlotBank,
    ids::FunctionRef,
    jit::{CallSite, CallTarget, ClosureInputs, DirectCall, JitInstruction},
};
use kagari_types::ty::TyKind;

impl Projection<'_> {
    pub(super) fn plan_call(&self, index: usize, mut call: CallSite) -> JitInstruction {
        if call.self_tail {
            return JitInstruction::Call(call);
        }
        if let CallTarget::Interface {
            ancestor,
            method,
            ref mut implementation,
            ..
        } = call.target
        {
            *implementation = self.implementation(index, ancestor, method);
            return JitInstruction::Call(call);
        }
        // Only a verified constructor bypasses guarded prediction. A singleton
        // incoming set is not exact: another caller can supply a different tag.
        let exact = if matches!(call.target, CallTarget::Closure(_))
            && let Some(Operands::MakeClosure { target, .. }) = self.receiver_origin(index)
        {
            Some(target)
        } else {
            None
        };
        match direct_call(
            self.program,
            [self.function.refs.len(), self.slots.len()],
            call,
            exact,
        ) {
            Some(direct) => JitInstruction::Direct(Box::new(direct)),
            None => JitInstruction::Call(call),
        }
    }

    // Preserve the ordinary call along with its exact declaration. Only
    // the graph knows whether this compilation can use current bindings.
    fn implementation(&self, index: usize, ancestor: u16, method: u32) -> Option<FunctionRef> {
        let Operands::MakeInterface { table, .. } = self.receiver_origin(index)? else {
            return None;
        };
        let supplier = self.program.supplier(self.id, table)?;
        // A known method may ignore self, but dispatch must still check liveness.
        if matches!(supplier.abi.receiver.kind(), TyKind::Host(_)) {
            return None;
        }
        let CompactTarget::Function(target) =
            *supplier.table(ancestor)?.targets.get(method as usize)?
        else {
            return None;
        };
        let child = self.program.function(target)?;
        (child.role == BodyRole::Ordinary
            && scalar_receiver(child)
                == (SlotBank::for_value(&supplier.abi.receiver) == SlotBank::Scalar))
            .then_some(target)
    }

    fn receiver_origin(&self, index: usize) -> Option<Operands> {
        let sites = self.program.known_receivers();
        let key = (self.id.index(), index as u32);
        let pos = sites
            .binary_search_by_key(&key, |s| (s.function.index(), s.call))
            .ok()?;
        let origin = self.code[sites[pos].constructor as usize];
        Some(origin.operands)
    }
}

pub(super) fn direct_call(
    program: &VerifiedCompactProgram,
    [ref_locals, scalar_locals]: [usize; 2],
    call: CallSite,
    candidate: Option<u32>,
) -> Option<DirectCall> {
    let (target, captures) = match call.target {
        CallTarget::Current(target) => (target, None),
        CallTarget::Closure(receiver) => {
            let target = candidate?;
            let entry = program.closure_entry(FunctionRef::new(target as usize))?;
            let (refs, scalars) = entry.capture_counts();
            let captures = ClosureInputs {
                receiver,
                refs: refs.try_into().ok()?,
                scalars: scalars.try_into().ok()?,
                dispatch_tag: 0,
            };
            (target, Some(captures))
        }
        _ => return None,
    };
    let id = FunctionRef::new(target as usize);
    let callee = program.function(id)?;
    if callee.role == BodyRole::Resume {
        return None;
    }
    call.direct(
        [ref_locals, scalar_locals],
        target,
        captures,
        scalar_receiver(callee),
        program.flow(id).inputs,
        program
            .groups(id)
            .and_then(|g| g.result())
            .map(|layout| (layout.width(), layout.has_root())),
    )
}
