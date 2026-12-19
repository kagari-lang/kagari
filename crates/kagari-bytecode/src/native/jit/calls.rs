//! Retain the verified wire call and its physical argument window.
use super::{Projection, scalar_receiver};
use crate::{
    program::CompactTarget, program::contract::BodyRole, verify::VerifiedCompactProgram,
    word::Operands,
};
use kagari_exec::{
    abi::representation::SlotBank,
    ids::FunctionRef,
    jit::{CallSite, CallTarget, ClosureInputs, DirectCall, JitInstruction, JitSlot},
};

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
        let candidate = match call.target {
            CallTarget::Closure(_) => match self.receiver_origin(index) {
                Some(Operands::MakeClosure { target, .. }) => Some(target),
                _ => None,
            },
            _ => None,
        };
        match direct_call(
            self.program,
            [self.function.refs.len(), self.slots.len()],
            call,
            candidate,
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
    // A semantic signature can also identify a closure with a different
    // physical ingress. Its captures precede the entire explicit window.
    let [refs, scalars] = program.flow(id).inputs;
    if refs != u32::from(call.args.roots) + captures.map_or(0, |c| u32::from(c.refs))
        || scalars
            != u32::from(call.args.scalars.count) + captures.map_or(0, |c| u32::from(c.scalars))
        || program
            .groups(id)
            .and_then(|g| g.result())
            .map(|layout| (layout.width(), layout.has_root()))
            != match call.result {
                JitSlot::Group(ids, root) => Some((ids.width(), root.is_some())),
                _ => None,
            }
    {
        return None;
    }
    let mut args = call.args;
    args.ref_base = placement(args.roots, args.ref_base, ref_locals)?;
    args.scalars.base = placement(args.scalars.count, args.scalars.base, scalar_locals)?;
    if captures.is_some() && args.roots != 0 && !args.deferred {
        return None;
    }
    Some(DirectCall {
        scalar_receiver: scalar_receiver(callee),
        slot: None,
        captures,
        args,
        pc: call.pc as usize,
        target: target as usize,
        result: call.result,
    })
}

/// An empty user window starts after all projected locals, even when
/// the callee has a hidden prefix. Preserve nonempty bases for replay.
fn placement(users: u16, wire: u16, locals: usize) -> Option<u16> {
    let locals = u16::try_from(locals).ok()?;
    let base = if users == 0 { locals } else { wire };
    (base >= locals).then_some(base)
}
