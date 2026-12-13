mod branches;
mod literals;
mod loops;
mod strings;

use self::literals::Literals;
use crate::bytecode::compact_emit::{
    EmitError, check_cancel,
    layout::BlockLayout,
    slots::{Edges, Slot, Slots},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_bytecode::word::{
    Opcode, Operands,
    numeric::{NumericBinaryOp, NumericOp},
};
use kagari_exec::operations::BinaryOp;
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::{BlockId, LocalId, TempId},
    instruction::{Instruction, MirValue},
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use std::iter;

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
    OmitLiteral(TempId),
    Immediate(Immediate),
    Concat,
}

#[derive(Clone, Copy)]
pub(super) enum Comparison {
    Less(MirValue),
    LessImmediate(i8),
    Equal(MirValue),
}

#[derive(Clone, Copy)]
pub(super) enum LoopOperand {
    Local(LocalId),
    Value(MirValue),
}

impl LoopOperand {
    pub(super) fn slot(self, slots: &Slots) -> Slot {
        match self {
            Self::Local(local) => slots.local(local),
            Self::Value(value) => slots.value(value),
        }
    }
}

pub(super) enum TailKind {
    Negated(MirValue),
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
        index: LoopOperand,
        limit: LoopOperand,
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
            TailKind::Negated(input)
            | TailKind::Switch {
                selector: input, ..
            } => [Some(input), None],
            TailKind::Loop { index, limit, .. } => [index, limit].map(|operand| match operand {
                LoopOperand::Value(value) => Some(value),
                LoopOperand::Local(_) => None,
            }),
        }
    }
}

#[derive(Default)]
pub(super) struct Fusions {
    pub(super) layout: BlockLayout,
    sequences: Vec<Vec<(usize, Sequence)>>,
    tails: Vec<Option<Tail>>,
    skipped: Vec<bool>,
    pending: Vec<loops::Candidate>,
}

impl Fusions {
    pub(super) fn select(
        function: &MirFunction,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let layout = BlockLayout::new(function, cancel)?;
        let mut uses = vec![0u8; function.temps.len()];
        let mut literals = Literals::new(function);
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
                literals.record(function, instruction);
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

        literals.resolve(cancel)?;
        let mut pending = Vec::new();
        let (tails, skipped) =
            branches::select(function, &layout, &uses, &literals, &mut pending, cancel)?;
        let mut by_block = vec![Vec::new(); function.blocks.len()];
        let mut candidates = pending.iter().peekable();
        for (index, block) in layout.blocks(function) {
            check_cancel(cancel)?;
            if skipped[index] {
                continue;
            }
            let sequences = &mut by_block[index];
            let pending_update = candidates
                .next_if(|candidate| candidate.block == index)
                .map(|candidate| candidate.tail.start);
            let tail = tails[index].as_ref();
            let len = tail.map_or(block.instructions.len(), |tail| tail.start);
            let mut start = 0;
            while start < len {
                check_cancel(cancel)?;
                if start + 3 <= len && strings::candidate(function, block, start, &uses) {
                    sequences.push((start, Sequence::Concat));
                    start += 3;
                    continue;
                }
                let instruction = &block.instructions[start];
                if let Some(immediate) = select_operand(
                    function,
                    &literals,
                    instruction,
                    pending_update == Some(start),
                ) {
                    literals.require(immediate.lhs, cancel)?;
                    sequences.push((start, Sequence::Immediate(immediate)));
                } else if let Instruction::LoadConst { dst, .. } | Instruction::Move { dst, .. } =
                    instruction
                    && uses[dst.temp.index()] != 0
                    && literals.get(*dst).is_some()
                {
                    sequences.push((start, Sequence::OmitLiteral(dst.temp)));
                } else {
                    for value in instruction.inputs() {
                        literals.require(value, cancel)?;
                    }
                }
                start += 1;
            }
            let inputs = tail.map_or_else(
                || {
                    [
                        block
                            .terminator
                            .as_ref()
                            .expect("sealed terminator")
                            .input(),
                        None,
                    ]
                },
                Tail::inputs,
            );
            for value in inputs
                .into_iter()
                .flatten()
                .chain(block.edge_arguments.iter().flatten().copied())
            {
                literals.require(value, cancel)?;
            }
        }
        // A later block can still require an earlier load or copy in a register.
        for sequences in &mut by_block {
            check_cancel(cancel)?;
            sequences.retain(|&(_, sequence)| match sequence {
                Sequence::OmitLiteral(temp) => !literals.required(temp),
                _ => true,
            });
        }
        Ok(Self {
            layout,
            sequences: by_block,
            tails,
            skipped,
            pending,
        })
    }

    // Allocate the ordinary path first. A failed tie or even one unrelated
    // taken-edge copy leaves that path, including its poll, intact.
    pub(super) fn finish_loops(
        &mut self,
        slots: &Slots,
        edges: &[Edges],
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        for candidate in self.pending.drain(..) {
            check_cancel(cancel)?;
            let loops::Candidate {
                block,
                tail,
                transfer,
            } = candidate;
            let TailKind::Loop { index, limit, .. } = tail.kind else {
                unreachable!()
            };
            if !edges[block][0].is_empty()
                || transfer.is_some_and(|id| !edges[id.index()][0].is_empty())
                || index.slot(slots) == limit.slot(slots)
            {
                continue;
            }
            // The checked backedge pair is (header counter, sum). An empty
            // parallel assignment therefore proves both use the same slot.
            self.tails[block] = Some(tail);
            if let Some(id) = transfer {
                self.skipped[id.index()] = true;
            }
        }
        Ok(())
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
                    Sequence::OmitLiteral(_) => continue,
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

fn select_operand(
    function: &MirFunction,
    literals: &Literals,
    instruction: &Instruction,
    pending_update: bool,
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
    let (ty, value) = literals.get(rhs)?;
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
        // A pending i64 step must not force a register load solely for the
        // fallback. Otherwise keep the single-word i64 register operations.
        (BuiltinType::I64, _, NumericBinaryOp::Add | NumericBinaryOp::Sub) if !pending_update => {
            return None;
        }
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
