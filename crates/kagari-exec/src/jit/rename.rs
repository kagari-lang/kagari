//! Read caller operands before assigning their results. Substitutions
//! can also carry already evaluated inputs or callee parameter indices.

use super::{
    CallTarget, DirectCall, EnumOp, InlineArgs, InlineBody, InstalledOp, JitInstruction, JitSlot,
    Prefix, ScalarCondition, ScalarOperand, ScalarTerminator, Transfer,
};

pub trait Rename {
    fn read(&mut self, slot: &mut u32);

    fn root(&mut self, slot: &mut u32);

    fn write(&mut self, slot: &mut u32);

    fn write_root(&mut self, slot: &mut u32);

    /// Only the hit edge defines this scalar.
    fn selected(&mut self, slot: &mut u32);

    /// An earlier operation already assigned this ID. It may still
    /// require resolution through a block parameter.
    fn forwarded(&mut self, id: &mut u32);
}

fn operand(value: &mut ScalarOperand, names: &mut impl Rename) {
    match value {
        ScalarOperand::Slot(src) => names.read(src),
        ScalarOperand::Immediate(_) => {}
    }
}

fn input(value: &mut JitSlot, names: &mut impl Rename) {
    match value {
        JitSlot::Group(ids, root) => {
            if let Some(r) = root {
                names.root(r);
            }
            for id in ids.as_mut_slice() {
                names.read(id);
            }
        }
        JitSlot::Scalar(src) => names.read(src),
        JitSlot::Root(src) => names.root(src),
        JitSlot::Empty => {}
    }
}

fn output(value: &mut JitSlot, names: &mut impl Rename) {
    match value {
        JitSlot::Group(ids, root) => {
            if let Some(r) = root {
                names.write_root(r);
            }
            for id in ids.as_mut_slice() {
                names.write(id);
            }
        }
        JitSlot::Scalar(dst) => names.write(dst),
        JitSlot::Root(dst) => names.write_root(dst),
        JitSlot::Empty => {}
    }
}

fn access(transfer: &mut Transfer, names: &mut impl Rename) {
    match transfer {
        Transfer::ReadScalar(dst) => names.write(dst),
        Transfer::WriteScalar(src) => names.read(src),
        Transfer::ReadRoot(dst) => names.write_root(dst),
        Transfer::WriteRoot(src) => names.root(src),
        Transfer::ReadGroup(dst) => dst
            .as_mut_slice()
            .iter_mut()
            .for_each(|word| names.write(word)),
        Transfer::WriteGroup(src) => src
            .as_mut_slice()
            .iter_mut()
            .for_each(|word| names.read(word)),
    }
}

fn target(binding: &mut CallTarget, names: &mut impl Rename) {
    match binding {
        CallTarget::Closure(receiver) | CallTarget::Interface { receiver, .. } => {
            names.root(receiver)
        }
        CallTarget::Current(_) | CallTarget::Helper(_) | CallTarget::Native(_) => {}
    }
}

fn direct(site: &mut DirectCall, names: &mut impl Rename) {
    if let Some(captures) = &mut site.captures {
        names.root(&mut captures.receiver);
    }
}

fn inline(body: &mut InlineBody, args: &mut InlineArgs, names: &mut impl Rename) {
    if let InlineArgs::Banks(args) = args {
        match &mut args.prefix {
            Prefix::None => {}
            Prefix::Closure { receiver, .. } | Prefix::Interface { receiver, .. } => {
                names.root(receiver)
            }
        }
    }
    match body {
        InlineBody::Fresh { root, result, .. } => {
            names.forwarded(root);
            names.write(result);
        }
        InlineBody::Scalar { result, .. } => names.write(result),
        InlineBody::Forward { src, result } => {
            names.forwarded(src);
            names.write(result);
        }
        // A setter indexes the callee's arguments. A getter names
        // the caller's result directly.
        InlineBody::Field { transfer, .. } => match transfer {
            Transfer::ReadScalar(dst) => names.write(dst),
            Transfer::ReadRoot(dst) => names.write_root(dst),
            Transfer::WriteScalar(_) | Transfer::WriteRoot(_) => {}
            Transfer::ReadGroup(_) | Transfer::WriteGroup(_) => {
                unreachable!("grouped access cannot be an inline summary")
            }
        },
    }
}

pub fn instruction(op: &mut JitInstruction, names: &mut impl Rename) {
    match op {
        JitInstruction::Constant { dst, .. } => names.write(dst),
        JitInstruction::Equal {
            left, right, dst, ..
        } => {
            names.root(left);
            names.root(right);
            names.write(dst);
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
            EnumOp::Tag { receiver, .. } | EnumOp::Scalar { receiver, .. } => {
                names.root(receiver);
                names.write(dst);
            }
            EnumOp::PairTag { receiver, .. } => {
                names.read(receiver);
                names.write(dst);
            }
            EnumOp::GroupRoot {
                receiver, payload, ..
            } => {
                names.read(receiver);
                names.root(payload);
                names.write_root(dst);
            }
            EnumOp::PairPayload {
                receiver, payload, ..
            } => {
                names.read(receiver);
                names.read(payload);
                names.write(dst);
            }
            EnumOp::Immediate { .. } | EnumOp::Construct { .. } => names.write_root(dst),
            EnumOp::Direct { receiver } | EnumOp::Nested { receiver, .. } => {
                names.root(receiver);
                names.write_root(dst);
            }
        },
        JitInstruction::BindArrayLength { root, length } => {
            names.root(root);
            operand(length, names);
        }
        JitInstruction::Array {
            receiver,
            index,
            transfer,
            ..
        } => {
            names.root(receiver);
            names.read(index);
            access(transfer, names);
        }
        JitInstruction::Field {
            receiver,
            transfer,
            prior,
            ..
        } => {
            names.root(receiver);
            if let Some(source) = prior {
                names.read(source);
            }
            access(transfer, names);
        }
        JitInstruction::Call(site) => {
            target(&mut site.target, names);
            output(&mut site.result, names);
        }
        JitInstruction::Direct(site) => {
            direct(site, names);
            output(&mut site.result, names);
        }
        JitInstruction::Dispatch(group) => {
            target(&mut group.call.target, names);
            output(&mut group.call.result, names);
            // Prediction arms use exactly the same receiver and results.
            for arm in &mut group.arms {
                arm.result = group.call.result;
                if let (Some(inputs), CallTarget::Closure(id)) =
                    (&mut arm.captures, group.call.target)
                {
                    inputs.receiver = id;
                }
            }
        }
        JitInstruction::Inline(site) => {
            target(&mut site.target, names);
            inline(&mut site.body, &mut site.args, names);
        }
        JitInstruction::Primitive { kind, .. } => match kind {
            InstalledOp::Intrinsic(_, dst) | InstalledOp::ReadScalar(_, dst) => names.write(dst),
            InstalledOp::ReadWide(words) => {
                for dst in words {
                    names.write(dst);
                }
            }
            InstalledOp::ReadRoot(dst)
            | InstalledOp::ReadPacked(_, dst)
            | InstalledOp::NativeLeaf { dst: Some(dst), .. } => names.write_root(dst),
            InstalledOp::WriteWide
            | InstalledOp::Write(_)
            | InstalledOp::WritePacked(_)
            | InstalledOp::NativeLeaf { dst: None, .. } => {}
        },
        JitInstruction::ArrayRepeat {
            value, count, dst, ..
        } => {
            input(value, names);
            names.read(count);
            names.write_root(dst);
        }
        JitInstruction::Concat { temporary, dst, .. } => {
            names.write_root(temporary);
            names.write_root(dst);
        }
        JitInstruction::Effect {
            inputs,
            output: result,
            ..
        } => {
            for src in inputs {
                input(src, names);
            }
            output(result, names);
        }
        JitInstruction::Literal { dst, .. } | JitInstruction::StaticRoot { dst, .. } => {
            names.write_root(dst)
        }
        JitInstruction::ClearRoot { dst } => names.write_root(dst),
        JitInstruction::CopyRoot { src, dst } => {
            names.root(src);
            names.write_root(dst);
        }
        JitInstruction::StageRoot { src, .. } => names.forwarded(src),
        JitInstruction::Construct(site) => names.write_root(&mut site.dst),
        JitInstruction::Allocate(plan) => names.write_root(&mut plan.site.dst),
    }
}

pub fn terminator(op: &mut ScalarTerminator, names: &mut impl Rename) {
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
            names.selected(first);
            if repeated {
                *second = *first;
            } else {
                names.selected(second);
            }
        }
        ScalarTerminator::ForLoop {
            index, limit, next, ..
        } => {
            names.read(index);
            names.read(limit);
            names.write(next);
        }
        ScalarTerminator::Return { value, .. } => input(value, names),
        ScalarTerminator::Jump { .. }
        | ScalarTerminator::Trap { .. }
        | ScalarTerminator::NativeFailure { .. } => {}
    }
}
