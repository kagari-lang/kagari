use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::word::Opcode;
use kagari_exec::operations::BinaryOp;
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    instruction::{Constant, Instruction, MirValue},
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};
use std::iter;

#[derive(Clone, Copy)]
pub(super) struct Immediate {
    pub(super) opcode: Opcode,
    pub(super) dst: MirValue,
    pub(super) lhs: MirValue,
    pub(super) imm: i8,
}

pub(super) enum Selected<'a> {
    Mir(&'a Instruction),
    Immediate(Immediate),
}

/// Store only accepted pairs, keyed by block and the index of the removed load.
#[derive(Default)]
pub(super) struct Fusions(Vec<Vec<(usize, Immediate)>>);

impl Fusions {
    pub(super) fn select(
        function: &MirFunction,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let mut uses = vec![0u8; function.temps.len()];
        let mut use_value = |value: MirValue| -> Result<(), EmitError> {
            check_cancel(cancel)?;
            let count = &mut uses[value.temp.index()];
            *count = (*count + 1).min(2);
            Ok(())
        };
        for block in &function.blocks {
            check_cancel(cancel)?;
            for instruction in &block.instructions {
                check_cancel(cancel)?;
                for value in instruction.inputs() {
                    use_value(value)?;
                }
            }
            for value in block
                .terminator
                .as_ref()
                .expect("sealed terminator")
                .input()
                .into_iter()
                .chain(block.edge_arguments.iter().flatten().copied())
            {
                use_value(value)?;
            }
        }

        let mut blocks = Vec::with_capacity(function.blocks.len());
        for block in &function.blocks {
            check_cancel(cancel)?;
            let mut pairs = Vec::new();
            for (index, pair) in block.instructions.windows(2).enumerate() {
                check_cancel(cancel)?;
                if let Some(immediate) = select_pair(function, &uses, &pair[0], &pair[1]) {
                    pairs.push((index, immediate));
                }
            }
            blocks.push(pairs);
        }
        Ok(Self(blocks))
    }

    /// The index of a fused operation is the arithmetic instruction's index,
    /// so both placement and origin attribution see the surviving operation.
    pub(super) fn instructions<'a>(
        &'a self,
        index: usize,
        block: &'a BasicBlock,
    ) -> impl Iterator<Item = (usize, Selected<'a>)> {
        let mut pairs = self.0.get(index).map_or(&[][..], Vec::as_slice).iter();
        let mut pair = pairs.next();
        let mut instructions = block.instructions.iter().enumerate();
        iter::from_fn(move || {
            let (index, instruction) = instructions.next()?;
            if let Some(&(load, immediate)) = pair
                && load == index
            {
                instructions.next().expect("adjacent arithmetic");
                pair = pairs.next();
                Some((index + 1, Selected::Immediate(immediate)))
            } else {
                Some((index, Selected::Mir(instruction)))
            }
        })
    }
}

fn select_pair(
    function: &MirFunction,
    uses: &[u8],
    load: &Instruction,
    arithmetic: &Instruction,
) -> Option<Immediate> {
    let Instruction::LoadConst {
        dst: literal,
        constant: Constant::I32(imm),
    } = *load
    else {
        return None;
    };
    let imm = i8::try_from(imm).ok()?;
    if uses[literal.temp.index()] != 1 {
        return None;
    }
    let (dst, lhs, rhs, op) = match *arithmetic {
        Instruction::Binary { dst, op, lhs, rhs } => (dst, lhs, rhs, op),
        Instruction::Numeric {
            dst,
            operation,
            lhs,
            rhs: Some(rhs),
        } => (dst, lhs, rhs, BinaryOp::Numeric(operation)),
        _ => return None,
    };
    if rhs != literal
        || ![lhs, rhs, dst].into_iter().all(|value| {
            matches!(function.temp_type(value.temp), Some(MirTy::Value(ty))
                if *ty.kind() == TyKind::Builtin(BuiltinType::I32))
        })
    {
        return None;
    }
    let opcode = match op {
        BinaryOp::Add => Opcode::AddI32Imm,
        BinaryOp::Sub => Opcode::SubI32Imm,
        BinaryOp::Mul => Opcode::MulI32Imm,
        BinaryOp::Numeric(operation) if operation.input == BuiltinType::I32 => match operation.op {
            IntegerOp::CheckedAdd => Opcode::AddI32Imm,
            IntegerOp::CheckedSub => Opcode::SubI32Imm,
            IntegerOp::CheckedMul => Opcode::MulI32Imm,
            _ => return None,
        },
        _ => return None,
    };
    Some(Immediate {
        opcode,
        dst,
        lhs,
        imm,
    })
}
