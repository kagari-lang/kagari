//! Enumerate direct and snapshot operands using the projection's bank rules.
use super::{Budget, invalid};
use crate::diagnostic::BackendCompileError;
use kagari_exec::jit::{
    CallArgs, EnumOp, EnumPayload, JitBody, JitInstruction as Op, ScalarSnapshot, ScalarTerminator,
    rename::{self, Rename},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::compact) enum Bank {
    Root,
    Scalar,
    Window,
}

#[derive(Default)]
pub(in crate::compact) struct Values {
    pub reads: Vec<(u32, Bank)>,
    pub writes: Vec<(u32, Bank)>,
}

impl Rename for Values {
    fn read(&mut self, id: &mut u32) {
        self.reads.push((*id, Bank::Scalar));
    }

    fn root(&mut self, id: &mut u32) {
        self.reads.push((*id, Bank::Root));
    }

    fn write(&mut self, id: &mut u32) {
        self.writes.push((*id, Bank::Scalar));
    }

    fn write_root(&mut self, id: &mut u32) {
        self.writes.push((*id, Bank::Root));
    }

    fn selected(&mut self, id: &mut u32) {
        self.write(id);
    }

    fn forwarded(&mut self, id: &mut u32) {
        self.reads.push((*id, Bank::Window));
    }
}

pub(super) fn snapshot(op: &Op) -> Option<CallArgs> {
    let scalars = |scalars: ScalarSnapshot| CallArgs {
        scalars,
        ..CallArgs::default()
    };
    Some(match op {
        Op::Call(site) => site.args,
        Op::Direct(site) | Op::Probe { call: site, .. } => site.args,
        Op::Dispatch(group) => group.call.args,
        Op::Primitive { args, .. } | Op::Concat { args, .. } => *args,
        Op::Allocate(plan) => plan.site.args,
        Op::Construct(site) => site.args,
        Op::Enum {
            operation: EnumOp::Construct { payload, .. },
            ..
        } => match *payload {
            EnumPayload::Root(args) | EnumPayload::Nested { args, .. } => args,
            EnumPayload::Scalar(s) => scalars(s),
            EnumPayload::Empty => return None,
        },
        _ => return None,
    })
}

impl Values {
    pub fn instruction(
        op: &Op,
        body: &JitBody,
        budget: &mut Budget,
    ) -> Result<Self, BackendCompileError> {
        let mut values = Self::default();
        rename::instruction(&mut op.clone(), &mut values);
        if let Some(args) = snapshot(op) {
            values.arguments(args, body, budget)?;
        }
        if let Op::Probe {
            call,
            view: Some((position, site)),
        } = op
        {
            let n = usize::from(call.args.roots);
            if *position >= n || site.args.roots != 0 {
                return Err(invalid("invalid private field argument"));
            }
            // Snapshot roots are the final reads. Only the fields, never
            // the virtual root, need a live SSA definition here.
            values.reads.swap_remove(values.reads.len() - n + position);
            values.arguments(site.args, body, budget)?;
        }
        Ok(values)
    }

    fn arguments(
        &mut self,
        args: CallArgs,
        body: &JitBody,
        budget: &mut Budget,
    ) -> Result<(), BackendCompileError> {
        let first = args.scalars.first as usize;
        let n = usize::from(args.scalars.count);
        let total = n + usize::from(args.roots);
        budget.spend(total, total * 8)?;
        let operands = body
            .ssa
            .operands
            .get(first..first + total)
            .ok_or_else(|| invalid("SSA operand range"))?;
        self.reads
            .extend(operands[..n].iter().map(|&id| (id, Bank::Scalar)));
        let bank = if args.deferred {
            Bank::Root
        } else {
            Bank::Window
        };
        self.reads
            .extend(operands[n..].iter().map(|&id| (id, bank)));
        Ok(())
    }

    pub fn terminator(term: &ScalarTerminator) -> Self {
        let mut values = Self::default();
        rename::terminator(&mut term.clone(), &mut values);
        values
    }
}
