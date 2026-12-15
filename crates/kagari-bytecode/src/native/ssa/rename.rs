//! Scalar locals in the projected caller, in read-before-write order.
//! Snapshots already name evaluated operands. Their window offsets, root
//! slots and positions within an inlined callee are separate namespaces.

use kagari_exec::jit::{
    EnumOp, InlineBody, InstalledOp, JitInstruction, JitSlot, ScalarCondition, ScalarOperand,
    ScalarTerminator, Transfer,
};

pub(super) trait Rename {
    fn read(&mut self, slot: &mut u32);

    fn write(&mut self, slot: &mut u32);

    /// A preceding setter already resolved this caller value.
    fn forwarded(&mut self, id: &mut u32);
}

fn operand(value: &mut ScalarOperand, names: &mut impl Rename) {
    match value {
        ScalarOperand::Slot(src) => names.read(src),
        ScalarOperand::Immediate(_) => {}
    }
}

fn slot(value: &mut JitSlot, visit: impl FnOnce(&mut u32)) {
    match value {
        JitSlot::Scalar(id) => visit(id),
        JitSlot::Root(_) | JitSlot::Empty => {}
    }
}

fn access(transfer: &mut Transfer, names: &mut impl Rename) {
    match transfer {
        Transfer::ReadScalar(dst) => names.write(dst),
        Transfer::WriteScalar(src) => names.read(src),
        Transfer::ReadRoot(_) | Transfer::WriteRoot(_) => {}
    }
}

pub(super) fn instruction(op: &mut JitInstruction, names: &mut impl Rename) {
    match op {
        JitInstruction::Constant { dst, .. } | JitInstruction::Equal { dst, .. } => {
            names.write(dst)
        }
        JitInstruction::Copy { src, dst } | JitInstruction::Hash { src, dst, .. } => {
            names.read(src);
            names.write(dst);
        }
        JitInstruction::Numeric { lhs, rhs, dst, .. } => {
            operand(lhs, names);
            if let Some(rhs) = rhs {
                operand(rhs, names);
            }
            names.write(dst);
        }
        JitInstruction::Enum { operation, dst, .. } => match operation {
            EnumOp::Tag { .. } | EnumOp::Scalar { .. } => names.write(dst),
            EnumOp::Construct { .. } | EnumOp::Direct { .. } => {}
        },
        JitInstruction::BindArrayLength { length, .. } => operand(length, names),
        JitInstruction::Array {
            index, transfer, ..
        } => {
            names.read(index);
            access(transfer, names);
        }
        JitInstruction::Field { transfer, .. } => access(transfer, names),
        JitInstruction::Call(site) => slot(&mut site.result, |dst| names.write(dst)),
        JitInstruction::Direct(site) => slot(&mut site.result, |dst| names.write(dst)),
        JitInstruction::Dispatch(group) => {
            // All alternatives implement one call and define one result.
            let (first, others) = group.split_first_mut().expect("nonempty dispatch");
            slot(&mut first.result, |dst| {
                names.write(dst);
                for other in others {
                    other.result = JitSlot::Scalar(*dst);
                }
            });
        }
        JitInstruction::Inline(site) => match &mut site.body {
            InlineBody::Fresh { result, .. } | InlineBody::Scalar { result, .. } => {
                names.write(result)
            }
            InlineBody::Forward { src, result } => {
                names.forwarded(src);
                names.write(result);
            }
            // A setter indexes the callee's arguments. A getter names
            // the caller's result directly.
            InlineBody::Field { transfer, .. } => match transfer {
                Transfer::ReadScalar(dst) => names.write(dst),
                Transfer::WriteScalar(_) | Transfer::ReadRoot(_) | Transfer::WriteRoot(_) => {}
            },
        },
        JitInstruction::Primitive { kind, .. } => match kind {
            InstalledOp::Sqrt(_, dst) | InstalledOp::Scalar(_, dst) => names.write(dst),
            InstalledOp::ReadRoot(_) | InstalledOp::Write(_) | InstalledOp::NativeLeaf { .. } => {}
        },
        JitInstruction::Effect { inputs, output, .. } => {
            for src in inputs.iter_mut().flatten() {
                names.read(src);
            }
            if let Some(dst) = output {
                names.write(dst);
            }
        }
        JitInstruction::Literal { .. }
        | JitInstruction::StaticRoot { .. }
        | JitInstruction::CopyRoot { .. }
        | JitInstruction::Construct(_)
        | JitInstruction::Allocate(_) => {}
    }
}

pub(super) fn terminator(op: &mut ScalarTerminator, names: &mut impl Rename) {
    match op {
        ScalarTerminator::Branch { condition, .. } => match condition {
            ScalarCondition::Truthy(src) => names.read(src),
            ScalarCondition::EqualI32 { lhs, rhs } => {
                names.read(lhs);
                names.read(rhs);
            }
            ScalarCondition::LessI32 { lhs, rhs } => {
                names.read(lhs);
                operand(rhs, names);
            }
        },
        ScalarTerminator::Switch { slot, .. } => names.read(slot),
        ScalarTerminator::Select(table) => {
            names.read(&mut table.slot);
            let [first, second] = &mut table.dst;
            let repeated = first == second;
            names.write(first);
            if repeated {
                *second = *first;
            } else {
                names.write(second);
            }
        }
        ScalarTerminator::ForLoop {
            index, limit, next, ..
        } => {
            names.read(index);
            names.read(limit);
            names.write(next);
        }
        ScalarTerminator::Return { value, .. } => slot(value, |src| names.read(src)),
        ScalarTerminator::Jump { .. } | ScalarTerminator::Trap { .. } => {}
    }
}
