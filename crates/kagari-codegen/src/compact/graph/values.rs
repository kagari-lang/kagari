//! Enumerate direct and snapshot operands using the projection's bank rules.
use super::{Budget, invalid};
use crate::diagnostic::BackendCompileError;
use kagari_exec::jit::{
    CallArgs, EnumOp, EnumPayload, InlineArgs, InlineBody, JitBody, JitInstruction as Op,
    ScalarSnapshot, ScalarTerminator,
    rename::{self, Rename},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Bank {
    Root,
    Scalar,
    Window,
}

#[derive(Default)]
pub(super) struct Values {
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
        Op::Direct(site) => site.args,
        Op::Dispatch(group) => group.call.args,
        Op::Inline(site) => match &site.args {
            InlineArgs::Snapshot(s) => scalars(*s),
            InlineArgs::Banks(b) => b.inputs,
        },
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
        if let Op::Inline(site) = op {
            match site.body {
                InlineBody::Forward { .. } => {
                    values.reads.last_mut().expect("forwarded value").1 = Bank::Scalar
                }
                InlineBody::Fresh { scalars, .. } => {
                    // The constructor was folded into this operation. Its
                    // recovery home is defined here, never read on entry.
                    let (root, _) = values.reads.pop().expect("fresh root");
                    values.writes.push((root, Bank::Root));
                    values.arguments(
                        CallArgs {
                            scalars,
                            ..CallArgs::default()
                        },
                        body,
                        budget,
                    )?;
                }
                _ => {}
            }
        }
        if let Some(mut args) = snapshot(op) {
            if matches!(op, Op::Inline(site) if matches!(site.body,InlineBody::Fresh{..})) {
                args.roots = 0;
            }
            values.arguments(args, body, budget)?;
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
