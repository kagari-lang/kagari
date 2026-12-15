//! Project sealed Compact bodies into the synchronous JIT contract.

mod managed;
mod substitute;

#[cfg(test)]
mod tests;

use self::{managed::Layouts, substitute::Budget};
use super::scalar::ProjectionError;
use crate::{
    program::{CompactVTable, SlotBank, SlotType, SwitchTable, TypedConstant},
    verify::{ReferenceFact, SelfTailCall, VerifiedCompactProgram, flow::VerifiedFlow},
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
        CallArgs, CallSite, CallTarget, InlineCall, JitBlock, JitBody, JitInstruction, JitSlot,
        ScalarCondition, ScalarOperand, ScalarTerminator, Selection,
    },
    protocol_exec::hashing::ScalarHash,
};
use kagari_types::{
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
    if function.is_async {
        return Ok(None);
    }
    let flow = program.flow(id);
    let param_count = flow.inputs[1] as usize;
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
    let mut projection = Projection {
        flow,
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
    let Some(blocks) = projection.blocks()? else {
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

enum Pending {
    Source(usize),
    Residual(Box<JitBlock>),
}

/// Dense output numbering in discovery order. Selection can bypass
/// verified blocks and add a residual switch.
struct BlockStarts {
    starts: Vec<Option<usize>>,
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
        if let Some(block) = self.starts[index] {
            return block;
        }
        let block = self.schedule(Pending::Source(index));
        self.starts[index] = Some(block);
        block
    }
}

struct Projection<'a> {
    flow: &'a VerifiedFlow,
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
    fn switch(&self, index: u32) -> Result<&SwitchTable, ProjectionError> {
        self.switches
            .get(index as usize)
            .ok_or(ProjectionError::Function(self.id))
    }

    fn binding(&self, op: DecodedInstruction) -> Option<JitInstruction> {
        let (root, length) = match (op.opcode, op.operands) {
            (_, Operands::MakeArray { dst, count, .. }) => {
                (dst, ScalarOperand::Immediate(count as i32))
            }
            (Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef, Operands::Abc { a, c, .. }) => {
                (a, ScalarOperand::Slot(c))
            }
            _ => return None,
        };
        (self.program.reference_fact(self.id, op.start_pc as u32) == Some(ReferenceFact::Array))
            .then_some(JitInstruction::BindArrayLength { root, length })
    }

    fn blocks(&mut self) -> Result<Option<Vec<JitBlock>>, ProjectionError> {
        let mut starts = BlockStarts {
            starts: vec![None; self.flow.len()],
            pending: VecDeque::new(),
            count: 0,
        };
        starts.include(0);
        let mut blocks = Vec::new();
        let mut budget = Budget::new();
        while let Some(item) = starts.pending.pop_front() {
            check(self.cancel)?;
            let block = match item {
                Pending::Source(index) => index,
                Pending::Residual(block) => {
                    blocks.push(*block);
                    continue;
                }
            };
            let staged_entry = self.flow.staged_entry(block);
            let mut instructions = Vec::new();
            let range = self.flow.operations(block);
            let edges = self.flow.successors(block);
            let end = range.end - 1;
            let explicit = self.terminator(self.code[end], edges, &mut starts)?;
            let limit = if explicit.is_some() { end } else { range.end };
            for index in range.start..limit {
                check(self.cancel)?;
                let instruction = self.code[index];
                let Some(projected) = self.instruction(instruction)? else {
                    return Ok(None);
                };
                if let JitInstruction::Call(call) = projected
                    && self.calls == CallPolicy::Inline
                {
                    self.plan_call(index, call, &mut instructions, &mut budget);
                } else {
                    instructions.push(projected);
                    if let Some(binding) = self.binding(instruction) {
                        instructions.push(binding);
                    }
                }
            }
            let terminator = explicit.unwrap_or_else(|| ScalarTerminator::Jump {
                target: starts.include(edges[0] as usize),
                poll: None,
            });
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
        edges: &[u32],
        starts: &mut BlockStarts,
    ) -> Result<Option<ScalarTerminator>, ProjectionError> {
        let pc = instruction.start_pc;
        // Verification orders fallthrough first. Keep the established
        // taken-first emission order independently of branch polarity.
        let mut branch = |condition, invert| {
            let taken = starts.include(edges[1] as usize);
            let next = starts.include(edges[0] as usize);
            let (yes, no) = if invert { (next, taken) } else { (taken, next) };
            ScalarTerminator::Branch { condition, yes, no }
        };
        Ok(Some(match (instruction.opcode, instruction.operands) {
            (
                Opcode::Jump | Opcode::JumpLong | Opcode::JumpBack | Opcode::JumpBackLong,
                Operands::Jump { .. },
            ) => {
                let back = matches!(instruction.opcode, Opcode::JumpBack | Opcode::JumpBackLong);
                ScalarTerminator::Jump {
                    target: starts.include(edges[0] as usize),
                    poll: back.then_some(pc),
                }
            }
            (
                opcode @ (Opcode::JumpIfTrue
                | Opcode::JumpIfTrueLong
                | Opcode::JumpIfFalse
                | Opcode::JumpIfFalseLong),
                Operands::Branch { condition, .. },
            ) => branch(
                ScalarCondition::Truthy(condition),
                matches!(opcode, Opcode::JumpIfFalse | Opcode::JumpIfFalseLong),
            ),
            (
                op @ (Opcode::JumpIfLtI32 | Opcode::JumpIfEqI32),
                Operands::CompareBranch {
                    lhs, rhs, invert, ..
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
            ),
            (
                Opcode::JumpIfLtI32Imm,
                Operands::CompareBranchImm {
                    lhs, imm, invert, ..
                },
            ) => branch(
                ScalarCondition::LessI32 {
                    lhs,
                    rhs: ScalarOperand::Immediate(imm),
                },
                invert,
            ),
            (
                opcode,
                Operands::ForLoop {
                    index, limit, step, ..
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
                back: starts.include(edges[1] as usize),
                exit: starts.include(edges[0] as usize),
            },
            (Opcode::Switch, Operands::Index { reg, index }) => {
                let switch = self.switch(index)?;
                let default = edges[0] as usize;
                let mut cases = Vec::with_capacity(switch.cases.len());
                let mut low = (i32::MAX, usize::MAX);
                for (case, &target) in switch.cases.iter().zip(&edges[1..]) {
                    check(self.cancel)?;
                    let key = case
                        .choice
                        .scalar_bits()
                        .ok_or(ProjectionError::Function(self.id))?;
                    let start = target as usize;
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
    fn row(&self, block: usize) -> Option<([u32; 2], usize, i32)> {
        let mut ops = self.flow.operations(block);
        let (dst, bits) = self.constant(self.code[ops.next()?])?;
        let mut outputs = [dst, dst];
        if !ops.is_empty()
            && let DecodedInstruction {
                opcode: Opcode::MoveScalar,
                operands: Operands::Ab { a, b },
                ..
            } = self.code[ops.start]
            && b == dst
        {
            outputs[1] = a;
            ops.start += 1;
        }
        let [edge] = *self.flow.successors(block) else {
            return None;
        };
        let mut target = edge as usize;
        let jump = |i: usize| matches!(self.code[i].opcode, Opcode::Jump | Opcode::JumpLong);
        if ops.is_empty() {
            // A second predecessor may target the jump itself.
            if jump(self.flow.operations(target).start) {
                target = self.flow.successors(target)[0] as usize;
            }
        } else if ops.len() != 1 || !jump(ops.start) {
            return None;
        }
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
        let Some((dst, join, _)) = self.row(first) else {
            return Ok(None);
        };
        if self.slots[dst[0] as usize] != ValueType::I32 {
            return Ok(None);
        }
        // A window of n lanes for n distinct signed keys never wraps past
        // MAX. An outlier implies a hole. Only a proven default may fill it.
        let fill = self
            .row(default)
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
            let Some((out, end, bits)) = self.row(start) else {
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
        let staged_entry = self.flow.staged_entry(default);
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
                    pc,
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
            (
                opcode @ (Opcode::CallDirect | Opcode::CallHelper),
                Operands::CallDirect {
                    ref_base,
                    scalar_base,
                    result,
                    target,
                },
            ) => {
                let binding = if opcode == Opcode::CallDirect {
                    CallTarget::Current(target)
                } else {
                    CallTarget::Helper(target)
                };
                if !self.managed_staging {
                    let (_, count) = self.program.user_inputs(FunctionRef::new(target as usize));
                    return Ok(Some(self.scalar_call(
                        pc,
                        binding,
                        scalar_base,
                        result,
                        count,
                    )));
                }
                banked_call(pc, binding, ref_base, scalar_base, result)
            }
            (
                Opcode::CallNative,
                Operands::CallNative {
                    ref_base,
                    scalar_base,
                    result,
                    import,
                },
            ) => {
                let binding = CallTarget::Native(import);
                if !self.managed_staging {
                    let signature = &self
                        .program
                        .native_import(self.id, import)
                        .ok_or(ProjectionError::Function(self.id))?
                        .signature;
                    return Ok(Some(self.scalar_call(
                        pc,
                        binding,
                        scalar_base,
                        result,
                        signature.params.len(),
                    )));
                }
                banked_call(pc, binding, ref_base, scalar_base, result)
            }
            (
                Opcode::CallClosure,
                Operands::CallClosure {
                    receiver,
                    ref_base,
                    scalar_base,
                    result,
                },
            ) => banked_call(
                pc,
                CallTarget::Closure(receiver),
                ref_base,
                scalar_base,
                result,
            ),
            (
                Opcode::CallInterface,
                Operands::CallInterface {
                    receiver,
                    contract,
                    ref_base,
                    scalar_base,
                    result,
                },
            ) => banked_call(
                pc,
                CallTarget::Interface { receiver, contract },
                ref_base,
                scalar_base,
                result,
            ),
            _ => {
                if let Some(mut access) = self.managed.project(instruction, self.cancel)? {
                    if let JitInstruction::Array { length, .. } = &mut access
                        && let Some(ReferenceFact::Extent(n)) =
                            self.program.reference_fact(self.id, pc as u32)
                    {
                        *length = Some(n);
                    }
                    access
                } else if let Some(constructor) = self.managed.constructor(instruction) {
                    constructor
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
        pc: usize,
        target: CallTarget,
        scalar_base: u32,
        result: ResultSlot,
        count: usize,
    ) -> JitInstruction {
        // The caller has neither local nor outgoing roots. Verification has
        // already matched every inhabited argument and the result to those
        // banks. Unit and Never returns have no physical destination.
        let base = if count == 0 {
            0
        } else {
            scalar_base - self.slots.len() as u32
        };
        let self_tail = matches!(target, CallTarget::Current(_))
            && self
                .self_tail_calls
                .binary_search_by_key(&pc, |site| site.call_pc)
                .is_ok();
        JitInstruction::Call(CallSite {
            pc,
            target,
            args: CallArgs::Snapshot {
                base,
                count: count as u32,
                self_tail,
            },
            result: destination(result),
        })
    }
}

fn banked_call(
    pc: usize,
    target: CallTarget,
    refs: u32,
    scalars: u32,
    result: ResultSlot,
) -> JitInstruction {
    JitInstruction::Call(CallSite {
        pc,
        target,
        args: CallArgs::Banks { refs, scalars },
        result: destination(result),
    })
}

fn destination(result: ResultSlot) -> JitSlot {
    match result {
        ResultSlot::Unit => JitSlot::Empty,
        ResultSlot::Scalar(slot) => JitSlot::Scalar(slot),
        ResultSlot::Ref(slot) => JitSlot::Root(slot),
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
        | (
            Opcode::MakeInterface,
            Operands::MakeInterface {
                bank: SlotBank::Ref,
                ..
            },
        )
        | (Opcode::StrConcatN, Operands::StrConcatN { .. })
        | (Opcode::StringPartsJoin, Operands::Abc { .. })
        | (Opcode::MakeArrayScalar, Operands::MakeArray { .. })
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
