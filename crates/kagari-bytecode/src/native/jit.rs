//! Project sealed Compact bodies into the synchronous JIT contract.

mod managed;
mod substitute;

#[cfg(test)]
mod tests;

use self::managed::Layouts;
use super::scalar::ProjectionError;
use crate::{
    program::{CompactVTable, SlotBank, SlotType, SwitchTable, TypedConstant},
    verify::{ClosureEntry, ConstructorUse, SelfTailCall, VerifiedCompactProgram},
    word::{
        DecodedInstruction, Opcode, Operands, ResultSlot,
        hashing::HashInput,
        numeric::{RightOperand, scalar_operation},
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
        InlineArgs, InlineBody, InlineCall, JitBlock, JitBody, JitInstruction, JitSlot,
        ScalarCondition, ScalarOperand, ScalarTerminator, Selection,
    },
    protocol_exec::hashing::ScalarHash,
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::collections::{HashMap, VecDeque};

/// Select the call contract of the consuming backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPolicy {
    /// Preserve every call for AOT, instruction-level consumers and probes.
    Canonical,
    /// Emit guarded substitutions with the original call on failure.
    Inline,
}

#[derive(Default)]
struct Targets<'a> {
    closures: HashMap<(&'a [Ty], &'a Ty), Vec<u32>>,
    interfaces: HashMap<&'a Ty, Vec<(&'a CompactVTable, SlotBank)>>,
}

const DISPATCH_LIMIT: usize = 8;

/// Temporary indexes for the exact image. Keep one extra entry per group
/// so a truncated set can never prove a substitution.
pub fn project_image(
    program: &VerifiedCompactProgram,
    calls: CallPolicy,
    cancel: &CancellationToken,
) -> Result<Vec<Option<JitBody>>, ProjectionError> {
    check(cancel)?;
    let functions = &program.program().functions;
    let mut targets = Targets::default();
    if calls == CallPolicy::Inline
        && !EXECUTION_CANCELLATION
        && cfg!(all(target_pointer_width = "64", target_endian = "little"))
    {
        for (id, f) in functions.iter().enumerate() {
            check(cancel)?;
            if !f.is_async
                && program.closure_entry(FunctionRef::new(id)).is_some()
                && f.signature.params.len() <= InlineCall::MAX_ARGS
            {
                let signature = (f.signature.params.as_slice(), &f.signature.result);
                let group = targets.closures.entry(signature).or_default();
                if group.len() <= DISPATCH_LIMIT {
                    group.push(id as u32);
                }
            }
        }
        for (table, abi) in program.interface_tables() {
            check(cancel)?;
            // Aliases carry no targets. Their suppliers appear exactly once.
            if abi.supplier.is_none() {
                let group = targets.interfaces.entry(&abi.interface).or_default();
                if group.len() <= DISPATCH_LIMIT {
                    group.push((table, SlotBank::for_value(&abi.receiver)));
                }
            }
        }
    }
    (0..functions.len())
        .map(|index| project_with(program, FunctionRef::new(index), calls, &targets, cancel))
        .collect()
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
/// Fault and poll PCs are Compact word starts. Returns record their own PC without
/// polling. For `ForLoop`, it commits the successful step before
/// testing and polling the taken back edge, whose origin is the offset word.
///
/// Returns an error for cancellation or an invalid function reference.
pub fn project(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    calls: CallPolicy,
    cancel: &CancellationToken,
) -> Result<Option<JitBody>, ProjectionError> {
    project_with(program, id, calls, &Targets::default(), cancel)
}

fn project_with(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    calls: CallPolicy,
    targets: &Targets<'_>,
    cancel: &CancellationToken,
) -> Result<Option<JitBody>, ProjectionError> {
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
    let mut projection = Projection {
        targets,
        calls,
        managed: Layouts::new(owner.index() as u32, program.layout(owner), function),
        program,
        code,
        constants,
        switches: &function.switches,
        self_tail_calls: program.self_tail_calls(id).ok_or_else(invalid)?,
        slots: &slots,
        managed_staging: !function.refs.is_empty() || function.max_out_refs != 0,
        id,
        cancel,
    };
    let Some(blocks) = projection.blocks(entry_pc)? else {
        return Ok(None);
    };
    check(cancel)?;
    Ok(Some(JitBody {
        overflow: program.program().overflow,
        slots,
        param_count,
        local_refs: function.refs.len(),
        outgoing_refs: usize::from(function.max_out_refs),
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

enum Pending {
    Source(usize),
    Residual(Box<JitBlock>),
}

struct BlockStarts {
    starts: Vec<Start>,
    pending: VecDeque<Pending>,
    count: usize,
}

impl BlockStarts {
    fn schedule(&mut self, item: Pending) -> usize {
        let block = self.count;
        self.count += 1;
        self.pending.push_back(item);
        block
    }

    fn include(&mut self, index: usize) -> usize {
        if let Start::Block(block) = self.starts[index] {
            return block;
        }
        let block = self.schedule(Pending::Source(index));
        self.starts[index] = Start::Block(block);
        block
    }
}

struct Projection<'a> {
    targets: &'a Targets<'a>,
    managed: Layouts<'a>,
    calls: CallPolicy,
    program: &'a VerifiedCompactProgram,
    code: &'a [DecodedInstruction],
    constants: &'a [TypedConstant],
    switches: &'a [SwitchTable],
    self_tail_calls: &'a [SelfTailCall],
    slots: &'a [ValueType],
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
            pending: VecDeque::new(),
            count: 0,
        };
        blocks.include(entry);
        Ok(blocks)
    }

    fn binding(&self, op: DecodedInstruction) -> Option<JitInstruction> {
        if self.calls != CallPolicy::Inline
            || !cfg!(all(target_pointer_width = "64", target_endian = "little"))
        {
            return None;
        }
        let (root, length) = match (op.opcode, op.operands) {
            (_, Operands::MakeArray { dst, count, .. }) => {
                (dst, ScalarOperand::Immediate(count as i32))
            }
            (Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef, Operands::Abc { a, c, .. }) => {
                (a, ScalarOperand::Slot(c))
            }
            _ => return None,
        };
        (self.program.constructor_use(self.id, op.start_pc as u32) == Some(ConstructorUse::Array))
            .then_some(JitInstruction::BindArrayLength { root, length })
    }

    fn blocks(&mut self, entry_pc: usize) -> Result<Option<Vec<JitBlock>>, ProjectionError> {
        let mut starts = self.block_starts(self.index(entry_pc)?)?;
        // IDs are assigned when a reachable edge first names a block. Building
        // in that order gives dense indices without emitting any dead blocks.
        let mut blocks = Vec::new();
        // Charge each expansion, including repeated sites of the same callee.
        let mut budget = 128usize;
        let mut choices = DISPATCH_LIMIT;
        while let Some(item) = starts.pending.pop_front() {
            check(self.cancel)?;
            let mut index = match item {
                Pending::Source(index) => index,
                Pending::Residual(block) => {
                    blocks.push(*block);
                    continue;
                }
            };
            let staged_entry = self.program.staged_entry(self.id, index);
            let mut instructions = Vec::new();
            let terminator = loop {
                check(self.cancel)?;
                let instruction = self.code[index];
                if let Some(terminator) = self.terminator(instruction, &mut starts)? {
                    break terminator;
                }
                let Some(projected) = self.instruction(instruction)? else {
                    return Ok(None);
                };
                if let Some(site) = self.inline_call(index, &projected, &instructions, &mut budget)
                {
                    let deferred = match &site.args {
                        InlineArgs::Snapshot { count, .. } => usize::from(*count),
                        InlineArgs::Banks(args) => args.sources.len(),
                    };
                    let constructor = if matches!(site.body, InlineBody::Fresh { .. }) {
                        2
                    } else {
                        0
                    };
                    instructions.truncate(instructions.len() - deferred - constructor);
                    instructions.push(JitInstruction::Inline(Box::new(site)));
                } else if budget != 0
                    && let Some(direct) = self.direct_call(index, &projected, &instructions, None)
                {
                    budget -= 1;
                    instructions.truncate(instructions.len() - direct.sources.len());
                    instructions.push(JitInstruction::Direct(Box::new(direct)));
                } else if choices > 0
                    && budget > 0
                    && !self.targets.closures.is_empty()
                    && let Some(group) =
                        self.dispatch(index, &projected, &instructions, choices.min(budget))
                {
                    choices -= group.len();
                    budget -= group.len();
                    instructions.truncate(instructions.len() - group[0].sources.len());
                    instructions.push(JitInstruction::Dispatch(group));
                } else {
                    instructions.push(projected);
                    if let Some(binding) = self.binding(instruction) {
                        instructions.push(binding);
                    }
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
            blocks.push(JitBlock {
                staged_entry,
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
                let default = target(i64::from(switch.default))?;
                let mut cases = Vec::with_capacity(switch.cases.len());
                let mut low = (i32::MAX, usize::MAX);
                for case in &switch.cases {
                    check(self.cancel)?;
                    let key = case
                        .choice
                        .scalar_bits()
                        .ok_or(ProjectionError::Function(self.id))?;
                    let start = target(i64::from(case.offset))?;
                    low = low.min((key as i32, start));
                    cases.push((key, start));
                }
                // Assign block IDs only to destinations we will actually visit.
                if let Some(end) = self.select(pc, reg, low, &cases, default, starts)? {
                    return Ok(Some(end));
                }
                let default = starts.include(default);
                for (_, target) in &mut cases {
                    check(self.cancel)?;
                    *target = starts.include(*target);
                }
                ScalarTerminator::Switch {
                    slot: reg,
                    cases,
                    default,
                }
            }
            (Opcode::ReturnScalar, Operands::A { a }) => ScalarTerminator::Return {
                pc,
                value: JitSlot::Scalar(a),
            },
            (Opcode::ReturnRef, Operands::A { a }) => ScalarTerminator::Return {
                pc,
                value: JitSlot::Root(a),
            },
            (Opcode::ReturnUnit, Operands::None) => ScalarTerminator::Return {
                pc,
                value: JitSlot::Empty,
            },
            (Opcode::Trap, Operands::None) => ScalarTerminator::Trap { pc },
            _ => return Ok(None),
        }))
    }

    fn constant(&self, op: DecodedInstruction) -> Option<(u32, u64)> {
        match (op.opcode, op.operands) {
            (Opcode::LoadImmI, Operands::Imm { dst, imm }) => Some((dst, i64::from(imm) as u64)),
            (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, index }) => {
                Some((reg, self.constants.get(index as usize)?.scalar_bits()?))
            }
            _ => None,
        }
    }

    // Recognize just the assignments performed on this edge. A different
    // predecessor is free to enter at the original load, copy or jump.
    fn row(&self, mut i: usize, starts: &BlockStarts) -> Option<([u32; 2], usize, i32)> {
        let (dst, bits) = self.constant(self.code[i])?;
        i += 1;
        let mut outputs = [dst, dst];
        if matches!(starts.starts[i], Start::Interior)
            && let (Opcode::MoveScalar, Operands::Ab { a, b }) =
                (self.code[i].opcode, self.code[i].operands)
            && b == dst
        {
            outputs[1] = a;
            i += 1;
        }
        let op = self.code[i];
        let target = match (op.opcode, op.operands) {
            (Opcode::Jump | Opcode::JumpLong, Operands::Jump { offset }) => {
                self.target(op, offset).ok()?
            }
            _ if !matches!(starts.starts[i], Start::Interior) => i,
            _ => return None,
        };
        Some((outputs, target, bits as i32))
    }

    fn select(
        &self,
        pc: usize,
        slot: u32,
        (low, first): (i32, usize),
        cases: &[(u64, usize)],
        default: usize,
        starts: &mut BlockStarts,
    ) -> Result<Option<ScalarTerminator>, ProjectionError> {
        if cases.len() < 2 || self.slots[slot as usize] != ValueType::I32 {
            return Ok(None);
        }
        let Some((dst, join, _)) = self.row(first, starts) else {
            return Ok(None);
        };
        if self.slots[dst[0] as usize] != ValueType::I32 {
            return Ok(None);
        }
        // A window of n lanes for n distinct signed keys never wraps past
        // MAX. An outlier implies a hole. Only a proven default may fill it.
        let fill = self
            .row(default, starts)
            .filter(|&(out, next, _)| (out, next) == (dst, join))
            .map(|(_, _, bits)| bits);
        let mut values = vec![fill.unwrap_or_default(); cases.len()];
        let mut other = Vec::new();
        for &(key, start) in cases {
            check(self.cancel)?;
            let index = (key as i32).wrapping_sub(low) as u32 as usize;
            if index >= values.len() {
                if fill.is_none() {
                    return Ok(None);
                }
                other.push((key, start));
                continue;
            }
            let Some((out, end, bits)) = self.row(start, starts) else {
                return Ok(None);
            };
            if (out, end) != (dst, join) {
                return Ok(None);
            }
            values[index] = bits;
        }
        if cases.len() - other.len() < 2 {
            return Ok(None);
        }
        // The miss still reads the incoming selector. A real projected
        // switch keeps the same edge costs and fallback in every backend.
        // The residual switch observes the same window as the original
        // default. Other paths into that default can only widen this fact.
        let staged_entry = self.program.staged_entry(self.id, default);
        let mut default = starts.include(default);
        if !other.is_empty() {
            for (_, start) in &mut other {
                check(self.cancel)?;
                *start = starts.include(*start);
            }
            let terminator = ScalarTerminator::Switch {
                slot,
                cases: other,
                default,
            };
            default = starts.schedule(Pending::Residual(Box::new(JitBlock {
                staged_entry,
                instructions: Vec::new(),
                terminator,
            })));
        }
        Ok(Some(ScalarTerminator::Select(Box::new(Selection {
            slot,
            low,
            dst,
            target: starts.include(join),
            default,
            site: (self.id.index(), pc),
            values: values.into_boxed_slice(),
        }))))
    }

    fn instruction(
        &mut self,
        instruction: DecodedInstruction,
    ) -> Result<Option<JitInstruction>, ProjectionError> {
        let pc = instruction.start_pc;
        Ok(Some(match (instruction.opcode, instruction.operands) {
            (Opcode::LoadImmI | Opcode::LoadConst | Opcode::LoadConstWide, _) => {
                let (dst, bits) = self
                    .constant(instruction)
                    .ok_or(ProjectionError::Function(self.id))?;
                JitInstruction::Constant { dst, bits }
            }
            (Opcode::MoveScalar, Operands::Ab { a, b }) => JitInstruction::Copy { dst: a, src: b },
            (Opcode::HashValue, Operands::Abc { a: dst, b: src, c }) => {
                let input = HashInput::decode(c).ok_or(ProjectionError::Function(self.id))?;
                if self.calls == CallPolicy::Inline
                    && !EXECUTION_CANCELLATION
                    && let HashInput::Scalar(ty) = input
                    && let Some(kind) = ScalarHash::for_slot(builtin_representation(ty))
                {
                    JitInstruction::Hash { dst, src, kind }
                } else {
                    let source = matches!(input, HashInput::Scalar(_)).then_some(src);
                    JitInstruction::Effect {
                        pc,
                        inputs: [source, None],
                        output: Some(dst),
                    }
                }
            }
            (Opcode::MoveToOutScalar, Operands::Ab { a, b }) if !self.managed_staging => {
                JitInstruction::Stage {
                    outgoing: a - self.slots.len() as u32,
                    src: b,
                }
            }
            (Opcode::MoveToOutScalar, Operands::Ab { a, b }) => {
                JitInstruction::StageBank { dst: a, src: b }
            }
            (Opcode::MoveRef | Opcode::MoveToOutRef, Operands::Ab { a, b }) => {
                JitInstruction::CopyRoot { dst: a, src: b }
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
                if let Some(access) = self.managed.project(instruction, self.cancel)? {
                    access
                } else if let Some(effect) = project_effect(instruction) {
                    effect
                } else {
                    return Ok(project_numeric(instruction));
                }
            }
        }))
    }

    fn scalar_call(
        &self,
        instruction: DecodedInstruction,
        scalar_base: u32,
        result: ResultSlot,
        signature: &Signature,
    ) -> Result<Option<JitInstruction>, ProjectionError> {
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
            scalar_base - self.slots.len() as u32
        };
        let self_tail = instruction.opcode == Opcode::CallDirect
            && self
                .self_tail_calls
                .binary_search_by_key(&pc, |site| site.call_pc)
                .is_ok();
        Ok(Some(JitInstruction::Call {
            pc,
            arg_base,
            arg_count,
            result,
            self_tail,
        }))
    }
}

fn banked_call(pc: usize, result: ResultSlot) -> JitInstruction {
    // Runtime consumes both windows at this PC and keeps ref results rooted.
    JitInstruction::CallWithBanks {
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

fn project_effect(instruction: DecodedInstruction) -> Option<JitInstruction> {
    // Pack only scalar locals, in wire order. Constructors with window operands
    // consume Runtime's already-staged slots rather than marshalling their bases.
    let (inputs, output) = match (instruction.opcode, instruction.operands) {
        (Opcode::MakeRange, Operands::MakeRange { start, end, .. }) => ([start, end], None),
        (Opcode::RangeBound, Operands::RangeBound { upper, .. }) => ([Some(upper), None], None),
        (Opcode::MakeCellScalar | Opcode::WriteCellScalar, Operands::Ab { b: src, .. })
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
            Opcode::MakeCellRef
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
    Some(JitInstruction::Effect {
        pc: instruction.start_pc,
        inputs,
        output,
    })
}

fn project_numeric(instruction: DecodedInstruction) -> Option<JitInstruction> {
    let numeric = scalar_operation(instruction)?;
    Some(JitInstruction::Numeric {
        pc: instruction.start_pc,
        op: numeric.op,
        dst: numeric.dst,
        lhs: ScalarOperand::Slot(numeric.lhs),
        rhs: numeric.rhs.map(|r| match r {
            RightOperand::Slot(i) => ScalarOperand::Slot(i),
            RightOperand::Immediate(n) => ScalarOperand::Immediate(n),
        }),
    })
}
