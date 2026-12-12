mod branches;
mod loops;
mod strings;

use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::{
    program::ConstantOperand,
    word::{
        Opcode, Operands,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_exec::operations::BinaryOp;
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::{BlockId, LocalId},
    instruction::{Constant, Instruction, MirValue},
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use std::{iter, ops::Range};

#[derive(Clone, Copy)]
pub(super) struct Immediate {
    pub(super) dst: MirValue,
    pub(super) lhs: MirValue,
    operation: ImmediateOp,
}

#[derive(Clone, Copy)]
enum ImmediateOp {
    Alu(Opcode, i32),
    Numeric(NumericOp, i8),
}

impl Immediate {
    pub(super) fn encode(self, dst: u32, lhs: u32) -> (Opcode, Operands) {
        match self.operation {
            ImmediateOp::Alu(opcode, imm) => (opcode, Operands::AluImm { dst, lhs, imm }),
            ImmediateOp::Numeric(op, imm) => (
                Opcode::NumericBinaryImm,
                Operands::NumericImm { dst, lhs, imm, op },
            ),
        }
    }
}

pub(super) enum Selected<'a> {
    Mir(&'a Instruction),
    Immediate(Immediate),
    Concat(strings::Concat<'a>),
}

#[derive(Clone, Copy)]
enum Sequence {
    OmitLiteral,
    Immediate(Immediate),
    Concat,
}

#[derive(Clone, Copy)]
pub(super) enum Comparison {
    Less(MirValue),
    LessImmediate(i8),
    Equal(MirValue),
}

pub(super) enum LoopLimit {
    Local(LocalId),
    Constant(MirValue),
}

pub(super) enum TailKind {
    Compare {
        lhs: MirValue,
        rhs: Comparison,
        invert: bool,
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
            TailKind::Compare { lhs, rhs, .. } => [
                Some(lhs),
                match rhs {
                    Comparison::Less(rhs) | Comparison::Equal(rhs) => Some(rhs),
                    Comparison::LessImmediate(_) => None,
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
                // MIR verification gives every temporary a single definition.
                if let Instruction::LoadConst { dst, constant } = instruction {
                    literals[dst.temp.index()] = integer_literal(function, *dst, constant);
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
                } else if let Some(count) = select_immediates(
                    function,
                    &uses,
                    &literals,
                    block,
                    start..len,
                    &mut sequences,
                ) {
                    start += count + 1;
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
            loop {
                let (index, instruction) = instructions.next()?;
                if sequences.peek().is_none_or(|(start, _)| *start != index) {
                    return Some((index, Selected::Mir(instruction)));
                }
                return match sequences.next().expect("selected sequence").1 {
                    Sequence::OmitLiteral => continue,
                    Sequence::Immediate(immediate) => Some((index, Selected::Immediate(immediate))),
                    Sequence::Concat => {
                        instructions.nth(1).expect("adjacent separator and join");
                        let (concat, _) = strings::pattern(&block.instructions[index..index + 3])
                            .expect("selected string sequence");
                        Some((index + 2, Selected::Concat(concat)))
                    }
                };
            }
        })
    }
}

fn builtin(function: &MirFunction, value: MirValue) -> Option<BuiltinType> {
    let MirTy::Value(ty) = function.temp_type(value.temp)? else {
        return None;
    };
    match ty.kind() {
        TyKind::Builtin(ty) => Some(*ty),
        _ => None,
    }
}

fn integer_literal(
    function: &MirFunction,
    dst: MirValue,
    constant: &Constant,
) -> Option<(BuiltinType, i64)> {
    let operand = match *constant {
        Constant::I32(value) => ConstantOperand::I32(value),
        Constant::I64(value) => ConstantOperand::I64(value),
        Constant::U64(value) => ConstantOperand::U64(value),
        _ => return None,
    };
    let ty = builtin(function, dst)?;
    Some((ty, operand.numeric_payload(ty)? as i64))
}

// A literal can feed several operations, e.g. (x * 2) / 2. Only erase
// its definition when every use is accounted for at the original point.
fn select_immediates(
    function: &MirFunction,
    uses: &[u8],
    literals: &[Option<(BuiltinType, i64)>],
    block: &BasicBlock,
    range: Range<usize>,
    sequences: &mut Vec<(usize, Sequence)>,
) -> Option<usize> {
    let start = range.start;
    let (load, rest) = block.instructions[range].split_first()?;
    let (literal, source) = match *load {
        Instruction::LoadConst { dst, .. } => (dst, dst),
        Instruction::Move { dst, src } => (dst, src),
        _ => return None,
    };
    let (ty, value) = literals[source.temp.index()]?;
    let count = uses[literal.temp.index()];
    if count == 0 || count == u8::MAX || !branches::exact(function, literal, ty) {
        return None;
    }
    let count = usize::from(count);
    let consumers = rest.get(..count)?;
    let scopes = block.instruction_scopes.get(start..=start + count)?;
    if scopes.iter().any(|scope| scope != &scopes[0]) {
        return None;
    }
    let original = sequences.len();
    sequences.push((start, Sequence::OmitLiteral));
    for (offset, instruction) in consumers.iter().enumerate() {
        let Some(immediate) = select_operand(function, literal, ty, value, instruction) else {
            sequences.truncate(original);
            return None;
        };
        sequences.push((start + offset + 1, Sequence::Immediate(immediate)));
    }
    Some(count)
}

fn select_operand(
    function: &MirFunction,
    literal: MirValue,
    ty: BuiltinType,
    value: i64,
    instruction: &Instruction,
) -> Option<Immediate> {
    let (dst, lhs, rhs, op) = match *instruction {
        Instruction::Binary { dst, op, lhs, rhs } => (dst, lhs, rhs, op),
        Instruction::Numeric {
            dst,
            operation,
            lhs,
            rhs: Some(rhs),
        } => (dst, lhs, rhs, BinaryOp::Numeric(operation)),
        _ => return None,
    };
    if rhs != literal || lhs == literal || dst == literal {
        return None;
    }
    let input = builtin(function, lhs)?;
    let op = match op {
        BinaryOp::Numeric(operation) if operation.input == input && operation.rhs == Some(ty) => {
            NumericBinaryOp::from_integer(operation.op)?
        }
        other => NumericBinaryOp::from_binary(other)?,
    };
    if !branches::exact(function, dst, input) {
        return None;
    }
    let byte_alu = |opcode| {
        Some(ImmediateOp::Alu(
            opcode,
            i32::from(i8::try_from(value).ok()?),
        ))
    };
    let operation = match (input, ty, op) {
        (BuiltinType::I32, BuiltinType::I32, NumericBinaryOp::Add) => byte_alu(Opcode::AddI32Imm)?,
        (BuiltinType::I32, BuiltinType::I32, NumericBinaryOp::Sub) => byte_alu(Opcode::SubI32Imm)?,
        (BuiltinType::I32, BuiltinType::I32, NumericBinaryOp::Mul) => byte_alu(Opcode::MulI32Imm)?,
        (BuiltinType::I32, BuiltinType::I32, NumericBinaryOp::Rem) => {
            ImmediateOp::Alu(Opcode::RemI32Imm, i32::try_from(value).ok()?)
        }
        // Keep the single-word i64 register operations on their direct path.
        (BuiltinType::I64, _, NumericBinaryOp::Add | NumericBinaryOp::Sub) => return None,
        _ => {
            let op = NumericOp::Binary { op, input, rhs: ty };
            let imm = i8::try_from(value).ok()?;
            op.immediate_contract(imm)?;
            ImmediateOp::Numeric(op, imm)
        }
    };
    Some(Immediate {
        dst,
        lhs,
        operation,
    })
}
