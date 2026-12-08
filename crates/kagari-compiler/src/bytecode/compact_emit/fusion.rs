mod branches;
mod loops;
mod strings;

use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::compact::word::Opcode;
use kagari_exec::operations::BinaryOp;
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::{BlockId, LocalId},
    instruction::{Constant, Instruction, MirValue},
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};
use std::iter;

#[derive(Clone, Copy)]
pub(super) struct Immediate {
    pub(super) opcode: Opcode,
    pub(super) dst: MirValue,
    pub(super) lhs: MirValue,
    pub(super) imm: i32,
}

pub(super) enum Selected<'a> {
    Mir(&'a Instruction),
    Immediate(Immediate),
    Concat(strings::Concat<'a>),
}

#[derive(Clone, Copy)]
enum Sequence {
    Immediate(Immediate),
    Concat,
}

#[derive(Clone, Copy)]
pub(super) enum CompareRhs {
    Value(MirValue),
    Immediate(i8),
}

pub(super) enum LoopLimit {
    Local(LocalId),
    Constant(MirValue),
}

pub(super) enum TailKind {
    Compare {
        lhs: MirValue,
        rhs: CompareRhs,
    },
    Switch {
        selector: MirValue,
        cases: Vec<(i32, BlockId)>,
        default: BlockId,
    },
    Loop {
        opcode: Opcode,
        index: LocalId,
        limit: LoopLimit,
        step: i8,
        head: BlockId,
        update: Span,
        back_edge: Span,
    },
}

pub(super) struct Tail {
    start: usize,
    pub(super) kind: TailKind,
}

impl Tail {
    pub(super) fn inputs(&self) -> [Option<MirValue>; 2] {
        match self.kind {
            TailKind::Compare { lhs, rhs } => [
                Some(lhs),
                match rhs {
                    CompareRhs::Value(rhs) => Some(rhs),
                    CompareRhs::Immediate(_) => None,
                },
            ],
            TailKind::Switch { selector, .. } => [Some(selector), None],
            TailKind::Loop {
                limit: LoopLimit::Constant(value),
                ..
            } => [Some(value), None],
            TailKind::Loop { .. } => [None, None],
        }
    }
}

#[derive(Default)]
pub(super) struct Fusions {
    sequences: Vec<Vec<(usize, Sequence)>>,
    tails: Vec<Option<Tail>>,
    skipped: Vec<bool>,
}

impl Fusions {
    pub(super) fn select(
        function: &MirFunction,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let mut uses = vec![0u8; function.temps.len()];
        let mut literals = vec![None; function.temps.len()];
        let mut use_value = |value: MirValue| -> Result<(), EmitError> {
            check_cancel(cancel)?;
            let count = &mut uses[value.temp.index()];
            *count = count.saturating_add(1);
            Ok(())
        };
        for block in &function.blocks {
            check_cancel(cancel)?;
            for instruction in &block.instructions {
                check_cancel(cancel)?;
                if let Instruction::LoadConst { dst, constant } = instruction {
                    literals[dst.temp.index()] = match constant {
                        Constant::I32(value) => Some((BuiltinType::I32, i64::from(*value))),
                        Constant::I64(value) => Some((BuiltinType::I64, *value)),
                        _ => None,
                    };
                }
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

        let (tails, skipped) = branches::select(function, &uses, &literals, cancel)?;
        let mut by_block = Vec::with_capacity(function.blocks.len());
        for (index, block) in function.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            let mut sequences = Vec::new();
            let len = tails[index]
                .as_ref()
                .map_or(block.instructions.len(), |tail| tail.start);
            let mut start = 0;
            while start < len {
                check_cancel(cancel)?;
                if start + 3 <= len && strings::candidate(function, block, start, &uses) {
                    sequences.push((start, Sequence::Concat));
                    start += 3;
                } else if start + 2 <= len
                    && let Some(immediate) = select_pair(
                        function,
                        &uses,
                        &block.instructions[start],
                        &block.instructions[start + 1],
                    )
                {
                    sequences.push((start, Sequence::Immediate(immediate)));
                    start += 2;
                } else {
                    start += 1;
                }
            }
            by_block.push(sequences);
        }
        Ok(Self {
            sequences: by_block,
            tails,
            skipped,
        })
    }

    pub(super) fn tail(&self, index: usize) -> Option<&Tail> {
        self.tails.get(index)?.as_ref()
    }

    pub(super) fn skips(&self, index: usize) -> bool {
        self.skipped.get(index).copied().unwrap_or(false)
    }

    /// Attribute a fused operation to its last original point. Concat requires
    /// the construction and join to share that point's source origin.
    pub(super) fn instructions<'a>(
        &'a self,
        index: usize,
        block: &'a BasicBlock,
    ) -> impl Iterator<Item = (usize, Selected<'a>)> {
        let mut sequences = self
            .sequences
            .get(index)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .peekable();
        let len = self
            .tail(index)
            .map_or(block.instructions.len(), |tail| tail.start);
        let mut instructions = block.instructions[..len].iter().enumerate();
        iter::from_fn(move || {
            let (index, instruction) = instructions.next()?;
            if sequences.peek().is_none_or(|(start, _)| *start != index) {
                return Some((index, Selected::Mir(instruction)));
            }
            match sequences.next().expect("selected sequence").1 {
                Sequence::Immediate(immediate) => {
                    instructions.next().expect("adjacent arithmetic");
                    Some((index + 1, Selected::Immediate(immediate)))
                }
                Sequence::Concat => {
                    instructions.nth(1).expect("adjacent separator and join");
                    let (concat, _) = strings::pattern(&block.instructions[index..index + 3])
                        .expect("selected string sequence");
                    Some((index + 2, Selected::Concat(concat)))
                }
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
        BinaryOp::Rem => Opcode::RemI32Imm,
        BinaryOp::Numeric(operation) if operation.input == BuiltinType::I32 => match operation.op {
            IntegerOp::CheckedAdd => Opcode::AddI32Imm,
            IntegerOp::CheckedSub => Opcode::SubI32Imm,
            IntegerOp::CheckedMul => Opcode::MulI32Imm,
            IntegerOp::CheckedRem => Opcode::RemI32Imm,
            _ => return None,
        },
        _ => return None,
    };
    if opcode != Opcode::RemI32Imm {
        i8::try_from(imm).ok()?;
    }
    Some(Immediate {
        opcode,
        dst,
        lhs,
        imm,
    })
}
