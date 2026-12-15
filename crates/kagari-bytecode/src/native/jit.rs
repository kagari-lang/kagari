//! Project sealed Compact bodies into the synchronous JIT contract.

mod managed;
mod substitute;

#[cfg(test)]
mod tests;

use self::{managed::Layouts, substitute::Budget};
use super::{
    check,
    scalar::{ProjectionError, constant},
    ssa::{arguments::Sites as ArgumentSites, extent},
};
use crate::{
    program::{CompactVTable, SlotBank, SlotType, SwitchTable, TypedConstant},
    verify::{
        ReferenceFact, SelfTailCall, VerifiedCompactProgram,
        flow::VerifiedFlow,
        operands::{Operation, Outgoing, Slot},
    },
    word::{
        DecodedInstruction, Opcode, Operands,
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
        ArrayBounds, CallArgs, CallSite, CallTarget, InlineCall, JitBlock, JitBody, JitInstruction,
        JitSlot, ScalarCondition, ScalarOperand, ScalarSnapshot, ScalarTerminator, ScalarWindow,
        Selection,
    },
    protocol_exec::hashing::ScalarHash,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    array,
    collections::{HashMap, VecDeque},
};

/// Select the call contract of the consuming backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPolicy {
    /// Keep exact candidates and ordinary calls without expanding their bodies.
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
/// References stay in Runtime. Scalar inputs retain their checked window
/// independently of when a backend materializes their carriers.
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
        arguments: ArgumentSites::default(),
        flow,
        targets,
        calls,
        extents: extent::derive(flow, code, constants, cancel)?,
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
        arguments: projection.arguments.output,
        overflow: program.program().overflow,
        slots,
        param_count,
        local_refs: function.refs.len(),
        outgoing_refs: usize::from(function.max_out_refs),
        outgoing_scalars: usize::from(function.max_out_scalars),
        blocks,
    }))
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
    arguments: ArgumentSites,
    flow: &'a VerifiedFlow,
    extents: Vec<(usize, ArrayBounds)>,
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
            self.arguments.enter(block);
            let explicit = self.terminator(self.code[end], edges, &mut starts)?;
            let limit = if explicit.is_some() { end } else { range.end };
            for index in range.start..limit {
                check(self.cancel)?;
                let instruction = self.code[index];
                let Some(projected) = self.instruction(index)? else {
                    return Ok(None);
                };
                if let JitInstruction::Call(call) = projected {
                    let adjacent = self.arguments.call(
                        self.flow,
                        index,
                        call.args,
                        &mut instructions,
                        self.cancel,
                    )?;
                    let (op, deferred) =
                        self.plan_call(index, call, &instructions, adjacent, &mut budget);
                    instructions.truncate(instructions.len() - deferred);
                    instructions.push(op);
                } else {
                    if matches!(projected, JitInstruction::Stage { .. }) {
                        self.arguments.stages += 1;
                    }
                    instructions.push(projected);
                    if let Some(binding) = self.binding(instruction) {
                        instructions.push(binding);
                    }
                }
                self.arguments
                    .written(self.flow.operands.operations[index].write);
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
        self.arguments.resolve(
            self.flow,
            &mut blocks,
            self.slots,
            &starts.starts,
            self.cancel,
        )?;
        Ok(Some(blocks))
    }

    fn terminator(
        &mut self,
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

    // Recognize just the assignments performed on this edge. A different
    // predecessor is free to enter at the original load, copy or jump.
    fn row(&self, block: usize) -> Option<([u32; 2], usize, i32)> {
        let mut ops = self.flow.operations(block);
        let (dst, bits) = constant(self.constants, self.code[ops.next()?])?;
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
        &mut self,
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
        if !self.managed_staging {
            self.arguments.select(default, join, &other, self.cancel)?;
        }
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

    fn instruction(&mut self, index: usize) -> Result<Option<JitInstruction>, ProjectionError> {
        let instruction = self.code[index];
        let operation = &self.flow.operands.operations[index];
        let pc = instruction.start_pc;
        Ok(Some(match (instruction.opcode, instruction.operands) {
            (Opcode::LoadImmI | Opcode::LoadConst | Opcode::LoadConstWide, _) => {
                let (dst, bits) = constant(self.constants, instruction)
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
                    effect(pc, operation)
                }
            }
            (Opcode::MoveToOutScalar, Operands::Ab { a, b }) => {
                if self.managed_staging {
                    JitInstruction::StageBank { dst: a, src: b }
                } else {
                    // The original ordinal is the definition identity
                    // until argument projection assigns dense value IDs.
                    JitInstruction::Stage {
                        pc,
                        value: index,
                        src: b,
                    }
                }
            }
            (Opcode::MoveRef | Opcode::MoveToOutRef, Operands::Ab { a, b }) => {
                JitInstruction::CopyRoot { dst: a, src: b }
            }
            (
                opcode @ (Opcode::CallDirect | Opcode::CallHelper),
                Operands::CallDirect {
                    ref_base, target, ..
                },
            ) => {
                let binding = if opcode == Opcode::CallDirect {
                    CallTarget::Current(target)
                } else {
                    CallTarget::Helper(target)
                };
                self.call(index, binding, ref_base)?
            }
            (
                Opcode::CallNative,
                Operands::CallNative {
                    ref_base, import, ..
                },
            ) => self.call(index, CallTarget::Native(import), ref_base)?,
            (
                Opcode::CallClosure,
                Operands::CallClosure {
                    receiver, ref_base, ..
                },
            ) => self.call(index, CallTarget::Closure(receiver), ref_base)?,
            (
                Opcode::CallInterface,
                Operands::CallInterface {
                    receiver,
                    contract,
                    ref_base,
                    ..
                },
            ) => self.call(
                index,
                CallTarget::Interface { receiver, contract },
                ref_base,
            )?,
            _ => {
                if let Some(mut access) = self.managed.project(instruction, self.cancel)? {
                    if let JitInstruction::Array { bounds, .. } = &mut access
                        && let Ok(i) = self.extents.binary_search_by_key(&index, |&(at, _)| at)
                    {
                        *bounds = self.extents[i].1;
                    }
                    access
                } else if let Some(constructor) = self.managed.constructor(instruction, operation) {
                    constructor
                } else if frame_effect(instruction.opcode) {
                    effect(pc, operation)
                } else {
                    return Ok(project_numeric(instruction));
                }
            }
        }))
    }

    fn call(
        &self,
        index: usize,
        target: CallTarget,
        refs: u32,
    ) -> Result<JitInstruction, ProjectionError> {
        let pc = self.code[index].start_pc;
        let operands = &self.flow.operands;
        let args = if self.managed_staging {
            let Outgoing::Consume {
                scalar_base,
                counts,
                ..
            } = operands.operations[index].outgoing
            else {
                return Err(ProjectionError::Function(self.id));
            };
            // Both absolute starts passed the verifier's bank bounds.
            CallArgs::Banks {
                bases: [refs as u16, scalar_base],
                counts,
            }
        } else {
            // The verified call has no roots. Its ordered inputs form a
            // contiguous scalar range relative to the outgoing base.
            let inputs = operands
                .arguments(index)
                .ok_or(ProjectionError::Function(self.id))?;
            let self_tail = matches!(target, CallTarget::Current(_))
                && self
                    .self_tail_calls
                    .binary_search_by_key(&pc, |site| site.call_pc)
                    .is_ok();
            CallArgs::Snapshot {
                inputs: ScalarSnapshot {
                    base: inputs.first().copied().and_then(Slot::scalar).unwrap_or(0),
                    first: self.arguments.first(),
                },
                count: inputs.len() as u16,
                self_tail,
            }
        };
        let result = match operands.operations[index].write {
            None => JitSlot::Empty,
            Some(Slot::Scalar(slot)) => JitSlot::Scalar(slot.into()),
            Some(Slot::Root(slot)) => JitSlot::Root(slot.into()),
        };
        Ok(JitInstruction::Call(CallSite {
            pc,
            target,
            args,
            result,
        }))
    }
}

fn scalar_window(op: &Operation) -> ScalarWindow {
    match op.outgoing {
        Outgoing::Consume {
            scalar_base,
            counts,
            ..
        } => ScalarWindow {
            base: scalar_base,
            count: counts[1],
        },
        Outgoing::LocalRefs(_) => ScalarWindow::default(),
        _ => unreachable!("verified call or constructor"),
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

// Runtime has a synchronous in-frame adapter for each of these operations.
// Argument roles belong to verification, independently of adapter selection.
fn frame_effect(opcode: Opcode) -> bool {
    matches!(
        opcode,
        Opcode::MakeRange
            | Opcode::RangeBound
            | Opcode::MakeCellScalar
            | Opcode::WriteCellScalar
            | Opcode::SetStructFieldScalar
            | Opcode::HostSetFieldScalar
            | Opcode::StoreStaticScalar
            | Opcode::MakeInterface
            | Opcode::ArrayRepeatRef
            | Opcode::ArrayGetRef
            | Opcode::ArraySetRef
            | Opcode::ArrayRepeatScalar
            | Opcode::ArraySetScalar
            | Opcode::ArrayGetScalar
            | Opcode::ReadCellScalar
            | Opcode::HostGetFieldScalar
            | Opcode::LoadStaticScalar
            | Opcode::GetTupleFieldScalar
            | Opcode::GetStructFieldScalar
            | Opcode::GetEnumPayloadScalar
            | Opcode::EnumTag
            | Opcode::TestEnumVariant
            | Opcode::StringEq
            | Opcode::StringNotEq
            | Opcode::IdentityEq
            | Opcode::IdentityNotEq
            | Opcode::MakeCellRef
            | Opcode::ReadCellRef
            | Opcode::WriteCellRef
            | Opcode::UpcastInterface
            | Opcode::DisplayString
            | Opcode::LoadString
            | Opcode::LoadStringWide
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticRef
            | Opcode::HostGetFieldRef
            | Opcode::HostSetFieldRef
            | Opcode::StrConcatN
            | Opcode::StringPartsJoin
            | Opcode::GetTupleFieldRef
            | Opcode::GetStructFieldRef
            | Opcode::GetEnumPayloadRef
            | Opcode::SetStructFieldRef
    )
}

fn effect(pc: usize, op: &Operation) -> JitInstruction {
    // Roots already live in Runtime. Preserve gaps between scalar reads
    // such as the missing first endpoint in an upper-only range.
    let mut reads = op
        .reads
        .into_iter()
        .filter(|read| !matches!(read, Some(Slot::Root(_))));
    let inputs = array::from_fn(|_| reads.next().flatten().and_then(Slot::scalar));
    debug_assert!(reads.flatten().next().is_none());
    debug_assert!(op.temporary.and_then(Slot::scalar).is_none());
    JitInstruction::Effect {
        pc,
        inputs,
        output: op.write.and_then(Slot::scalar),
    }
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
