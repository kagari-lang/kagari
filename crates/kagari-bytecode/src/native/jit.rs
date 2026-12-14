//! Project sealed Compact bodies into the synchronous JIT contract.

#[cfg(test)]
mod tests;

use super::scalar::ProjectionError;
use crate::{
    program::{ConstantOperand, SlotBank, SlotType, SwitchTable, TypedConstant},
    verify::{ClosureEntry, SelfTailCall, VerifiedCompactProgram},
    word::{
        DecodedInstruction, Opcode, Operands, ResultSlot,
        numeric::{NumericBinaryOp, NumericOp},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{ValueType, builtin_representation},
    },
    ids::FunctionRef,
    jit::{
        InlineCall, ScalarBlock, ScalarBody, ScalarCondition, ScalarInstruction, ScalarOperand,
        ScalarTerminator,
    },
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

/// Select the call contract of the consuming backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPolicy {
    /// Preserve every call for AOT, instruction-level consumers and probes.
    Canonical,
    /// Emit guarded substitutions with the original call on failure.
    Inline,
}

/// Project a synchronous body. The scalar ingress prefix keeps Compact order:
/// captures first, then materialized scalar parameters in signature order.
/// References stay in Runtime, which also owns outgoing staging for bodies
/// with reference locals or an outgoing reference window.
///
/// Only blocks reachable from entry are lowered. Reachable unsupported
/// instructions yield `Ok(None)`; dead code does not disqualify a body.
/// Direct and exact helper calls do not require a projectable callee. Runtime
/// resolves the call at its original PC from the caller's lease.
///
/// Fault and poll PCs are Compact word starts. The consumer polls on return
/// before reading the result. For `ForLoop`, it commits the checked step before
/// testing and polling the taken back edge, whose origin is the offset word.
///
/// Returns an error for cancellation or an invalid function reference.
pub fn project(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    calls: CallPolicy,
    cancel: &CancellationToken,
) -> Result<Option<ScalarBody>, ProjectionError> {
    check(cancel)?;
    let invalid = || ProjectionError::Function(id);
    let function = program.function(id).ok_or_else(invalid)?;
    let closure = program.closure_entry(id);
    if function.is_async {
        return Ok(None);
    }
    // The seal proves each bank's prefix and allocates no slot for Never.
    let mut param_count = closure.map_or(0, |entry| entry.capture_counts().1);
    for ty in &function.signature.params {
        check(cancel)?;
        if !ty.is_never() && SlotBank::for_value(ty) == SlotBank::Scalar {
            param_count += 1;
        }
    }
    let mut slots = Vec::with_capacity(function.scalars.len());
    for slot in &function.scalars {
        check(cancel)?;
        let SlotType::Value(ty) = slot else {
            return Ok(None);
        };
        let Some(ty) = scalar_type(ty) else {
            return Ok(None);
        };
        slots.push(ty);
    }
    let owner = program.owner_module(id).ok_or_else(invalid)?;
    let constants = &program
        .program()
        .modules
        .get(owner.index())
        .ok_or_else(invalid)?
        .constants;
    let code = program.instructions(id).ok_or_else(invalid)?;
    let entry_pc = closure.map_or(0, ClosureEntry::entry_pc);
    let projection = Projection {
        calls,
        program,
        code,
        constants,
        switches: &function.switches,
        self_tail_calls: program.self_tail_calls(id).ok_or_else(invalid)?,
        scalar_locals: function.scalars.len() as u32,
        managed_staging: !function.refs.is_empty() || function.max_out_refs != 0,
        id,
        cancel,
    };
    let Some(blocks) = projection.blocks(entry_pc)? else {
        return Ok(None);
    };
    check(cancel)?;
    Ok(Some(ScalarBody {
        slots,
        param_count,
        outgoing_scalars: usize::from(function.max_out_scalars),
        blocks,
    }))
}

fn check(cancel: &CancellationToken) -> Result<(), ProjectionError> {
    cancel.check().map_err(|_| ProjectionError::Cancelled)
}

#[derive(Clone, Copy)]
enum Start {
    Interior,
    Unreached,
    Block(usize),
}

struct BlockStarts {
    starts: Vec<Start>,
    pending: Vec<usize>,
}

impl BlockStarts {
    fn include(&mut self, index: usize) -> usize {
        if let Start::Block(block) = self.starts[index] {
            return block;
        }
        let block = self.pending.len();
        self.starts[index] = Start::Block(block);
        self.pending.push(index);
        block
    }
}

struct Projection<'a> {
    calls: CallPolicy,
    program: &'a VerifiedCompactProgram,
    code: &'a [DecodedInstruction],
    constants: &'a [TypedConstant],
    switches: &'a [SwitchTable],
    self_tail_calls: &'a [SelfTailCall],
    scalar_locals: u32,
    managed_staging: bool,
    id: FunctionRef,
    cancel: &'a CancellationToken,
}

impl Projection<'_> {
    fn index(&self, pc: usize) -> Result<usize, ProjectionError> {
        self.code
            .binary_search_by_key(&pc, |instruction| instruction.start_pc)
            .map_err(|_| ProjectionError::Function(self.id))
    }

    fn target(
        &self,
        instruction: DecodedInstruction,
        offset: i64,
    ) -> Result<usize, ProjectionError> {
        // The seal admits only logical starts and uses the same base as dispatch.
        let pc = (instruction.start_pc as i64 + offset) as usize;
        self.index(pc)
    }

    fn switch(&self, index: u32) -> Result<&SwitchTable, ProjectionError> {
        self.switches
            .get(index as usize)
            .ok_or(ProjectionError::Function(self.id))
    }

    fn block_starts(&self, entry: usize) -> Result<BlockStarts, ProjectionError> {
        // Discover explicit targets before lowering, so a back edge can split
        // what would otherwise look like a straight-line block. This pass does
        // not lower instructions or decide eligibility.
        let mut starts = vec![Start::Interior; self.code.len()];
        for &instruction in &self.code[entry..] {
            check(self.cancel)?;
            let mut mark = |offset| -> Result<(), ProjectionError> {
                starts[self.target(instruction, offset)?] = Start::Unreached;
                Ok(())
            };
            match instruction.operands {
                Operands::Jump { offset }
                | Operands::Branch { offset, .. }
                | Operands::CompareBranch { offset, .. }
                | Operands::CompareBranchImm { offset, .. }
                | Operands::ForLoop { offset, .. } => mark(offset)?,
                Operands::Index { index, .. } if instruction.opcode == Opcode::Switch => {
                    let table = self.switch(index)?;
                    mark(i64::from(table.default))?;
                    for case in &table.cases {
                        check(self.cancel)?;
                        mark(i64::from(case.offset))?;
                    }
                }
                _ => {}
            }
        }
        let mut blocks = BlockStarts {
            starts,
            pending: Vec::new(),
        };
        blocks.include(entry);
        Ok(blocks)
    }

    fn blocks(&self, entry_pc: usize) -> Result<Option<Vec<ScalarBlock>>, ProjectionError> {
        let mut starts = self.block_starts(self.index(entry_pc)?)?;
        // IDs are assigned when a reachable edge first names a block. Building
        // in that order gives dense indices without emitting any dead blocks.
        let mut blocks = Vec::new();
        while let Some(&start) = starts.pending.get(blocks.len()) {
            let mut instructions = Vec::new();
            let mut index = start;
            let terminator = loop {
                check(self.cancel)?;
                let instruction = self.code[index];
                if let Some(terminator) = self.terminator(instruction, &mut starts)? {
                    break terminator;
                }
                let Some(projected) = self.instruction(instruction)? else {
                    return Ok(None);
                };
                if let Some(site) = self.inline_call(instruction, projected, &instructions) {
                    instructions.truncate(instructions.len() - usize::from(site.count));
                    instructions.push(ScalarInstruction::Inline(site));
                } else {
                    instructions.push(projected);
                }
                // Verification requires a next start for every fallthrough.
                index += 1;
                if !matches!(starts.starts[index], Start::Interior) {
                    break ScalarTerminator::Jump {
                        target: starts.include(index),
                        poll: None,
                    };
                }
            };
            blocks.push(ScalarBlock {
                instructions,
                terminator,
            });
        }
        Ok(Some(blocks))
    }

    fn terminator(
        &self,
        instruction: DecodedInstruction,
        starts: &mut BlockStarts,
    ) -> Result<Option<ScalarTerminator>, ProjectionError> {
        let pc = instruction.start_pc;
        let target = |offset| self.target(instruction, offset);
        let fallthrough = || self.index(instruction.next_pc);
        let mut branch = |condition, invert, offset| -> Result<_, ProjectionError> {
            let taken = starts.include(target(offset)?);
            let next = starts.include(fallthrough()?);
            let (yes, no) = if invert { (next, taken) } else { (taken, next) };
            Ok(ScalarTerminator::Branch { condition, yes, no })
        };
        Ok(Some(match (instruction.opcode, instruction.operands) {
            (
                Opcode::Jump | Opcode::JumpLong | Opcode::JumpBack | Opcode::JumpBackLong,
                Operands::Jump { offset },
            ) => {
                let back = matches!(instruction.opcode, Opcode::JumpBack | Opcode::JumpBackLong);
                ScalarTerminator::Jump {
                    target: starts.include(target(offset)?),
                    poll: back.then_some(pc),
                }
            }
            (
                opcode @ (Opcode::JumpIfTrue
                | Opcode::JumpIfTrueLong
                | Opcode::JumpIfFalse
                | Opcode::JumpIfFalseLong),
                Operands::Branch { condition, offset },
            ) => branch(
                ScalarCondition::Truthy(condition),
                matches!(opcode, Opcode::JumpIfFalse | Opcode::JumpIfFalseLong),
                offset,
            )?,
            (
                op @ (Opcode::JumpIfLtI32 | Opcode::JumpIfEqI32),
                Operands::CompareBranch {
                    lhs,
                    rhs,
                    invert,
                    offset,
                },
            ) => branch(
                if op == Opcode::JumpIfEqI32 {
                    ScalarCondition::EqualI32 { lhs, rhs }
                } else {
                    ScalarCondition::LessI32 {
                        lhs,
                        rhs: ScalarOperand::Slot(rhs),
                    }
                },
                invert,
                offset,
            )?,
            (
                Opcode::JumpIfLtI32Imm,
                Operands::CompareBranchImm {
                    lhs,
                    imm,
                    invert,
                    offset,
                },
            ) => branch(
                ScalarCondition::LessI32 {
                    lhs,
                    rhs: ScalarOperand::Immediate(imm),
                },
                invert,
                offset,
            )?,
            (
                opcode,
                Operands::ForLoop {
                    index,
                    limit,
                    step,
                    offset,
                },
            ) => ScalarTerminator::ForLoop {
                predicate: opcode
                    .loop_control()
                    .ok_or(ProjectionError::Function(self.id))?
                    .1,
                pc,
                index,
                limit,
                step,
                back: starts.include(target(offset)?),
                exit: starts.include(fallthrough()?),
            },
            (Opcode::Switch, Operands::Index { reg, index }) => {
                let switch = self.switch(index)?;
                let default = starts.include(target(i64::from(switch.default))?);
                let mut cases = Vec::with_capacity(switch.cases.len());
                for case in &switch.cases {
                    check(self.cancel)?;
                    let key =
                        constant_bits(&case.choice).ok_or(ProjectionError::Function(self.id))?;
                    cases.push((key, starts.include(target(i64::from(case.offset))?)));
                }
                ScalarTerminator::Switch {
                    slot: reg,
                    cases,
                    default,
                }
            }
            (Opcode::ReturnScalar, Operands::A { a }) => {
                ScalarTerminator::Return { pc, value: Some(a) }
            }
            (Opcode::ReturnRef, Operands::A { .. }) => ScalarTerminator::ReturnRef { pc },
            (Opcode::ReturnUnit, Operands::None) => ScalarTerminator::Return { pc, value: None },
            (Opcode::Trap, Operands::None) => ScalarTerminator::Trap { pc },
            _ => return Ok(None),
        }))
    }

    fn instruction(
        &self,
        instruction: DecodedInstruction,
    ) -> Result<Option<ScalarInstruction>, ProjectionError> {
        let pc = instruction.start_pc;
        Ok(Some(match (instruction.opcode, instruction.operands) {
            (Opcode::LoadImmI, Operands::Imm { dst, imm }) => ScalarInstruction::Constant {
                dst,
                bits: i64::from(imm) as u64,
            },
            (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, index }) => {
                let bits = self
                    .constants
                    .get(index as usize)
                    .and_then(constant_bits)
                    .ok_or(ProjectionError::Function(self.id))?;
                ScalarInstruction::Constant { dst: reg, bits }
            }
            (Opcode::MoveScalar, Operands::Ab { a, b }) => {
                ScalarInstruction::Copy { dst: a, src: b }
            }
            (Opcode::MoveToOutScalar, Operands::Ab { a, b }) if !self.managed_staging => {
                ScalarInstruction::Stage {
                    outgoing: a - self.scalar_locals,
                    src: b,
                }
            }
            (Opcode::CallDirect | Opcode::CallHelper, Operands::CallDirect { result, .. })
            | (Opcode::CallNative, Operands::CallNative { result, .. })
                if self.managed_staging =>
            {
                banked_call(pc, result)
            }
            (Opcode::CallClosure, Operands::CallClosure { result, .. })
            | (Opcode::CallInterface, Operands::CallInterface { result, .. }) => {
                banked_call(pc, result)
            }
            (
                Opcode::CallDirect | Opcode::CallHelper,
                Operands::CallDirect {
                    scalar_base,
                    result,
                    target,
                    ..
                },
            ) => {
                let signature = &self
                    .program
                    .function(FunctionRef::new(target as usize))
                    .ok_or(ProjectionError::Function(self.id))?
                    .signature;
                return self.scalar_call(instruction, scalar_base, result, signature);
            }
            (
                Opcode::CallNative,
                Operands::CallNative {
                    scalar_base,
                    result,
                    import,
                    ..
                },
            ) => {
                let signature = &self
                    .program
                    .native_import(self.id, import)
                    .ok_or(ProjectionError::Function(self.id))?
                    .signature;
                return self.scalar_call(instruction, scalar_base, result, signature);
            }
            _ => {
                if let Some(effect) = project_effect(instruction) {
                    effect
                } else {
                    return project_numeric(instruction, self.id);
                }
            }
        }))
    }

    /// Only a consecutive run in this block can become a deferred snapshot.
    /// A branch into any later stage or call would have split the block.
    fn inline_call(
        &self,
        op: DecodedInstruction,
        projected: ScalarInstruction,
        block: &[ScalarInstruction],
    ) -> Option<InlineCall> {
        if self.calls == CallPolicy::Canonical
            || EXECUTION_CANCELLATION
            || op.opcode != Opcode::CallDirect
        {
            return None;
        }
        let Operands::CallDirect { target, .. } = op.operands else {
            return None;
        };
        let ScalarInstruction::Call {
            pc,
            arg_base,
            arg_count,
            result: Some(result),
            self_tail: false,
        } = projected
        else {
            return None;
        };
        let summary = self
            .program
            .inline_target(FunctionRef::new(target as usize))?;
        if summary.depth == 0 || summary.ends[0] != 0 || arg_count > InlineCall::MAX_ARGS {
            return None;
        }
        let mut args = [0; InlineCall::MAX_ARGS];
        let stages = &block[block.len().checked_sub(arg_count)?..];
        for (index, stage) in stages.iter().enumerate() {
            let ScalarInstruction::Stage { outgoing, src } = *stage else {
                return None;
            };
            if outgoing != arg_base + index as u32 {
                return None;
            }
            args[index] = u16::try_from(src).ok()?;
        }
        Some(InlineCall {
            pc: u32::try_from(pc).ok()?,
            result,
            args,
            count: arg_count as u8,
            depth: u8::try_from(summary.depth).ok()?,
            slots: u16::try_from(arg_base.checked_add(summary.ends[1])?).ok()?,
            value: summary.value,
        })
    }

    fn scalar_call(
        &self,
        instruction: DecodedInstruction,
        scalar_base: u32,
        result: ResultSlot,
        signature: &Signature,
    ) -> Result<Option<ScalarInstruction>, ProjectionError> {
        // The seal checked the bases and result against this concrete signature.
        let pc = instruction.start_pc;
        if !signature.result.is_never() && scalar_type(&signature.result).is_none() {
            return Ok(None);
        }
        for ty in &signature.params {
            check(self.cancel)?;
            if scalar_type(ty).is_none() {
                return Ok(None);
            }
        }
        let result = match result {
            ResultSlot::Unit => None,
            ResultSlot::Scalar(slot) => Some(slot),
            ResultSlot::Ref(_) => return Ok(None),
        };
        let arg_count = signature.params.len();
        let arg_base = if arg_count == 0 {
            0
        } else {
            scalar_base - self.scalar_locals
        };
        let self_tail = instruction.opcode == Opcode::CallDirect
            && self
                .self_tail_calls
                .binary_search_by_key(&pc, |site| site.call_pc)
                .is_ok();
        Ok(Some(ScalarInstruction::Call {
            pc,
            arg_base,
            arg_count,
            result,
            self_tail,
        }))
    }
}

fn banked_call(pc: usize, result: ResultSlot) -> ScalarInstruction {
    // Runtime consumes both windows at this PC and keeps ref results rooted.
    ScalarInstruction::CallWithBanks {
        pc,
        scalar_result: match result {
            ResultSlot::Scalar(slot) => Some(slot),
            ResultSlot::Ref(_) | ResultSlot::Unit => None,
        },
    }
}

fn scalar_type(ty: &Ty) -> Option<ValueType> {
    // The ABI describes carriers; each Numeric operation keeps its exact domain.
    match ty.kind() {
        TyKind::Builtin(BuiltinType::Never | BuiltinType::String) => None,
        TyKind::Builtin(ty) => Some(builtin_representation(*ty)),
        _ => None,
    }
}

fn constant_bits(constant: &TypedConstant) -> Option<u64> {
    match (&constant.value, constant.ty) {
        (ConstantOperand::Unit, BuiltinType::Unit) => Some(0),
        (ConstantOperand::Bool(value), BuiltinType::Bool) => Some(u64::from(*value)),
        (ConstantOperand::Char(value), BuiltinType::Char) => Some(u64::from(u32::from(*value))),
        _ => constant.value.numeric_payload(constant.ty),
    }
}

fn project_effect(instruction: DecodedInstruction) -> Option<ScalarInstruction> {
    // Pack only scalar locals, in wire order. Constructors with window operands
    // consume Runtime's already-staged slots rather than marshalling their bases.
    let (inputs, output) = match (instruction.opcode, instruction.operands) {
        (
            Opcode::MoveToOutScalar | Opcode::MakeCellScalar | Opcode::WriteCellScalar,
            Operands::Ab { b: src, .. },
        )
        | (Opcode::SetStructFieldScalar, Operands::StructFieldWrite { src, .. })
        | (Opcode::HostSetFieldScalar, Operands::Field { value: src, .. })
        | (Opcode::StoreStaticScalar, Operands::Index { reg: src, .. })
        | (
            Opcode::MakeInterface,
            Operands::MakeInterface {
                receiver: src,
                bank: SlotBank::Scalar,
                ..
            },
        )
        | (Opcode::ArrayRepeatRef, Operands::Abc { c: src, .. })
        | (Opcode::ArrayGetRef | Opcode::ArraySetRef, Operands::Abc { b: src, .. }) => {
            ([Some(src), None], None)
        }
        (Opcode::ArrayRepeatScalar | Opcode::ArraySetScalar, Operands::Abc { b, c, .. }) => {
            ([Some(b), Some(c)], None)
        }
        (Opcode::ArrayGetScalar, Operands::Abc { b, c, .. }) => ([Some(b), None], Some(c)),
        (Opcode::ReadCellScalar, Operands::Ab { b: dst, .. })
        | (Opcode::HostGetFieldScalar, Operands::Field { value: dst, .. })
        | (Opcode::LoadStaticScalar, Operands::Index { reg: dst, .. })
        | (Opcode::GetTupleFieldScalar, Operands::TupleField { dst, .. })
        | (
            Opcode::GetStructFieldScalar
            | Opcode::GetEnumPayloadScalar
            | Opcode::EnumTag
            | Opcode::TestEnumVariant,
            Operands::AggregateRead { dst, .. },
        )
        | (
            Opcode::StringEq | Opcode::StringNotEq | Opcode::IdentityEq | Opcode::IdentityNotEq,
            Operands::Abc { a: dst, .. },
        ) => ([None, None], Some(dst)),
        (
            Opcode::MoveToOutRef
            | Opcode::MoveRef
            | Opcode::MakeCellRef
            | Opcode::ReadCellRef
            | Opcode::WriteCellRef
            | Opcode::UpcastInterface
            | Opcode::DisplayString,
            Operands::Ab { .. },
        )
        | (
            Opcode::LoadString
            | Opcode::LoadStringWide
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticRef,
            Operands::Index { .. },
        )
        | (Opcode::HostGetFieldRef | Opcode::HostSetFieldRef, Operands::Field { .. })
        | (Opcode::MakeClosure, Operands::MakeClosure { .. })
        | (
            Opcode::MakeInterface,
            Operands::MakeInterface {
                bank: SlotBank::Ref,
                ..
            },
        )
        | (Opcode::StrConcatN, Operands::StrConcatN { .. })
        | (Opcode::StringPartsJoin, Operands::Abc { .. })
        | (Opcode::MakeArrayScalar | Opcode::MakeArrayRef, Operands::MakeArray { .. })
        | (Opcode::MakeStruct | Opcode::MakeEnum, Operands::Construct { .. })
        | (Opcode::MakeTuple, Operands::MakeTuple { .. })
        | (Opcode::GetTupleFieldRef, Operands::TupleField { .. })
        | (Opcode::GetStructFieldRef | Opcode::GetEnumPayloadRef, Operands::AggregateRead { .. })
        | (Opcode::SetStructFieldRef, Operands::StructFieldWrite { .. }) => ([None, None], None),
        _ => return None,
    };
    Some(ScalarInstruction::Effect {
        pc: instruction.start_pc,
        inputs,
        output,
    })
}

fn project_numeric(
    instruction: DecodedInstruction,
    id: FunctionRef,
) -> Result<Option<ScalarInstruction>, ProjectionError> {
    let (op, dst, lhs, rhs) = match (instruction.opcode, instruction.operands) {
        (Opcode::NumericBinaryImm, Operands::NumericImm { dst, lhs, imm, op }) => {
            (op, dst, lhs, Some(ScalarOperand::Immediate(i32::from(imm))))
        }
        (
            Opcode::NumericBinary | Opcode::NumericUnary | Opcode::NumericConvert,
            Operands::Numeric { dst, lhs, rhs, op },
        ) => (op, dst, lhs, rhs.map(ScalarOperand::Slot)),
        (
            opcode,
            Operands::Abc {
                a: dst,
                b: lhs,
                c: rhs,
            },
        ) => {
            let (op, ty) = match opcode {
                Opcode::AddI32 => (NumericBinaryOp::Add, BuiltinType::I32),
                Opcode::SubI32 => (NumericBinaryOp::Sub, BuiltinType::I32),
                Opcode::MulI32 => (NumericBinaryOp::Mul, BuiltinType::I32),
                Opcode::EqI32 => (NumericBinaryOp::Eq, BuiltinType::I32),
                Opcode::LtI32 => (NumericBinaryOp::Lt, BuiltinType::I32),
                Opcode::AddI64 => (NumericBinaryOp::Add, BuiltinType::I64),
                Opcode::SubI64 => (NumericBinaryOp::Sub, BuiltinType::I64),
                Opcode::LtI64 => (NumericBinaryOp::Lt, BuiltinType::I64),
                _ => return Ok(None),
            };
            (
                NumericOp::Binary {
                    op,
                    input: ty,
                    rhs: ty,
                },
                dst,
                lhs,
                Some(ScalarOperand::Slot(rhs)),
            )
        }
        (opcode, Operands::AluImm { dst, lhs, imm }) => {
            let op = match opcode {
                Opcode::AddI32Imm => NumericBinaryOp::Add,
                Opcode::SubI32Imm => NumericBinaryOp::Sub,
                Opcode::MulI32Imm => NumericBinaryOp::Mul,
                Opcode::RemI32Imm => NumericBinaryOp::Rem,
                _ => return Ok(None),
            };
            let ty = BuiltinType::I32;
            (
                NumericOp::Binary {
                    op,
                    input: ty,
                    rhs: ty,
                },
                dst,
                lhs,
                Some(ScalarOperand::Immediate(imm)),
            )
        }
        _ => return Ok(None),
    };
    let op = op
        .contract()
        .ok_or(ProjectionError::Function(id))?
        .evaluation;
    let lhs = ScalarOperand::Slot(lhs);
    Ok(Some(ScalarInstruction::Numeric {
        pc: instruction.start_pc,
        op,
        dst,
        lhs,
        rhs,
    }))
}
