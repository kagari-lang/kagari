//! Scoped common subexpression elimination for extensional SSA scalars.

use super::Work;
use crate::{
    function::{BasicBlock, MirFunction, dominance::BlockDominance},
    ids::{BlockId, TempId},
    instruction::{Constant, Instruction, MirValue, Reuse, Terminator},
    verify::MirVerificationError,
};
use kagari_base::span::Span;
use kagari_exec::{
    abi::representation::builtin_representation,
    operations::{BinaryOp, UnaryOp},
    slots::SemanticSlots,
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};
use std::{
    collections::HashMap,
    mem::{Discriminant, discriminant},
};

#[cfg(test)]
mod tests;

/// Edit previously verified SSA. DCE removes bypassed moves after rewriting
/// uses. Discard the raw module on failure and reverify before deriving facts.
pub(super) fn apply(
    function: &mut MirFunction,
    dominance: Option<BlockDominance>,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.check()?;
    let mut values = Available::default();
    if let [block] = function.blocks.as_mut_slice() {
        return values.visit(block, &function.semantic, work);
    }
    let tree = match dominance {
        Some(tree) => tree,
        None => BlockDominance::compute(function.entry, &function.blocks, || work.check())?,
    };
    let mut pending = vec![Visit::Enter(function.entry)];
    while let Some(visit) = pending.pop() {
        work.check()?;
        match visit {
            Visit::Enter(block) => {
                let mark = values.inserted.len();
                values.visit(
                    &mut function.blocks[block.index()],
                    &function.semantic,
                    work,
                )?;
                pending.push(Visit::Exit(mark));
                for &child in tree.children(block).iter().rev() {
                    work.check()?;
                    pending.push(Visit::Enter(child));
                }
            }
            Visit::Exit(mark) => {
                while values.inserted.len() > mark {
                    work.check()?;
                    let key = values.inserted.pop().expect("scoped expression");
                    values.leaders.remove(&key);
                }
            }
        }
    }
    Ok(())
}

enum Visit {
    Enter(BlockId),
    Exit(usize),
}

#[derive(Default)]
struct Available {
    leaders: HashMap<Key, MirValue>,
    inserted: Vec<Key>,
    // Unlike expression availability, these facts belong to SSA definitions:
    // every reachable use is dominated by the original definition and its leader.
    aliases: HashMap<TempId, MirValue>,
}

impl Available {
    fn visit(
        &mut self,
        block: &mut BasicBlock,
        semantic: &SemanticSlots,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let transfer =
            block.instructions.len() == 1 && matches!(block.terminator, Some(Terminator::Jump(_)));
        for (instruction, &span) in block.instructions.iter_mut().zip(&block.instruction_spans) {
            work.check()?;
            if !self.aliases.is_empty() {
                self.rewrite_inputs(instruction, work)?;
            }
            let Some((key, dst)) = Key::of(instruction, semantic) else {
                continue;
            };
            if let Some(&src) = self.leaders.get(&key) {
                // A literal passed straight to a join can be materialized
                // there without keeping an earlier value live across branches.
                if transfer
                    && matches!(key.expression, Expression::Literal(_))
                    && block.edge_arguments[0].as_slice() == [dst]
                {
                    continue;
                }
                *instruction = Instruction::Move { dst, src };
                if work.release || span == Span::default() {
                    self.aliases.insert(dst.temp, src);
                }
            } else {
                self.leaders.insert(key, dst);
                self.inserted.push(key);
            }
        }
        if !self.aliases.is_empty() {
            work.check()?;
            block
                .terminator
                .as_mut()
                .expect("CFG terminator")
                .rewrite_input(|value| self.rewrite(value));
            for value in block.edge_arguments.iter_mut().flatten() {
                work.check()?;
                self.rewrite(value);
            }
        }
        Ok(())
    }

    fn rewrite_inputs(
        &self,
        instruction: &mut Instruction,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let mut result = Ok(());
        instruction.rewrite_inputs(|value| {
            if result.is_ok() {
                result = work.check().map(|()| self.rewrite(value));
            }
        });
        result
    }

    fn rewrite(&self, value: &mut MirValue) {
        if let Some(&leader) = self.aliases.get(&value.temp) {
            *value = leader;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    ty: BuiltinType,
    expression: Expression,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Expression {
    // The exact result type distinguishes physically equal integer literals of
    // different widths. Float literals compare by bits, including NaNs and -0.
    Literal(u64),
    Unary(Discriminant<UnaryOp>, TempId),
    Binary(Discriminant<BinaryOp>, TempId, TempId),
    Numeric(Discriminant<IntegerOp>, TempId, Option<TempId>),
    Convert(TempId),
}

impl Key {
    fn of(instruction: &Instruction, semantic: &SemanticSlots) -> Option<(Self, MirValue)> {
        // A dominating check succeeded on every path to this use. Keep the
        // first operation at its original location, even when its result dies.
        if !matches!(instruction.legality().reuse, Reuse::Pure | Reuse::Checked) {
            return None;
        }
        let scalar = |value| scalar_type(value, semantic);
        let (dst, ty, expression) = match *instruction {
            Instruction::LoadConst { dst, ref constant } => (
                dst,
                scalar(dst)?,
                Expression::Literal(literal_bits(constant)?),
            ),
            Instruction::Unary { dst, op, operand } => {
                let ty = scalar(dst)?;
                let input = scalar(operand)?;
                match op {
                    UnaryOp::Not if input == BuiltinType::Bool && ty == input => {}
                    UnaryOp::Neg if ty == input => {}
                    _ => return None,
                }
                (dst, ty, Expression::Unary(discriminant(&op), operand.temp))
            }
            // One function has one overflow policy. Verified SSA operands fix
            // all input domains, including shift widths. Key.ty fixes the
            // result domain, including the exact target of a conversion.
            Instruction::Convert { dst, src, .. } => {
                (dst, scalar(dst)?, Expression::Convert(src.temp))
            }
            Instruction::Numeric {
                dst,
                operation,
                lhs,
                rhs,
            } => (
                dst,
                scalar(dst)?,
                Expression::Numeric(discriminant(&operation.op), lhs.temp, rhs.map(|v| v.temp)),
            ),
            Instruction::Binary {
                dst,
                op: BinaryOp::Numeric(operation),
                lhs,
                rhs,
            } => (
                dst,
                scalar(dst)?,
                Expression::Numeric(discriminant(&operation.op), lhs.temp, Some(rhs.temp)),
            ),
            Instruction::Binary { dst, op, lhs, rhs } => {
                let ty = scalar(dst)?;
                let input = scalar(lhs)?;
                if scalar(rhs)? != input {
                    return None;
                }
                match op {
                    BinaryOp::Eq
                    | BinaryOp::NotEq
                    | BinaryOp::Lt
                    | BinaryOp::Gt
                    | BinaryOp::Le
                    | BinaryOp::Ge
                        if ty == BuiltinType::Bool => {}
                    BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem
                        if ty == input => {}
                    _ => return None,
                }
                // Only payload-free operations reach here. Preserve operand
                // order rather than relying on commutativity or NaN behavior.
                (
                    dst,
                    ty,
                    Expression::Binary(discriminant(&op), lhs.temp, rhs.temp),
                )
            }
            _ => return None,
        };
        Some((Self { ty, expression }, dst))
    }
}

fn scalar_type(value: MirValue, semantic: &SemanticSlots) -> Option<BuiltinType> {
    let TyKind::Builtin(ty) = semantic.registers.get(&value.temp.index())?.kind() else {
        return None;
    };
    (!matches!(ty, BuiltinType::Never | BuiltinType::String)
        && value.ty == builtin_representation(*ty))
    .then_some(*ty)
}

fn literal_bits(constant: &Constant) -> Option<u64> {
    Some(match *constant {
        Constant::Unit => 0,
        Constant::Bool(value) => u64::from(value),
        Constant::I32(value) => u64::from(value.cast_unsigned()),
        Constant::I64(value) => value.cast_unsigned(),
        Constant::U64(value) => value,
        Constant::F32(value) => u64::from(value.to_bits()),
        Constant::F64(value) => value.to_bits(),
        Constant::Char(value) => u64::from(u32::from(value)),
        Constant::Str(_) => return None,
    })
}
