//! Project sealed Compact bodies into the synchronous JIT contract.

mod dispatch;
mod groups;
mod iteration;
mod managed;
mod substitute;

#[cfg(test)]
mod tests;

use self::{managed::Layouts, substitute::EXPANSION_LIMIT};
use super::{
    check,
    scalar::{ProjectionError, constant},
    ssa::{definitions::Definitions, extent},
};
use crate::{
    program::{CompactFunction, SwitchTable, TypedConstant},
    verify::{
        ReferenceFact, SelfTailCall, Supplier, VerifiedCompactProgram,
        flow::VerifiedFlow,
        groups::{Action, Groups},
        iteration::Iteration,
        operands::{Operation, Outgoing, Slot},
        roots,
    },
    word::{
        DecodedInstruction, Opcode, Operands,
        hashing::HashInput,
        numeric::{RightOperand, scalar_operation},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{SlotBank, ValueType, builtin_representation},
    },
    exec_types::GeneratedEntry,
    ids::FunctionRef,
    jit::{
        CallArgs, CallSite, CallTarget, Constructor, ConstructorKind, EnumOp, GroupResult,
        JitBlock, JitBody, JitInstruction, JitSlot, JumpKind, NativeSsa, ScalarCondition,
        ScalarOperand, ScalarTerminator, Selection,
    },
    layout::transport::ScalarGroup,
    protocol_exec::hashing::ScalarHash,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::collections::{HashMap, VecDeque};
#[cfg(feature = "jit-call-controls")]
use std::env;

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
    interfaces: HashMap<&'a Ty, Vec<Supplier<'a>>>,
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
    if calls == CallPolicy::Inline && !EXECUTION_CANCELLATION {
        for (id, f) in functions.iter().enumerate() {
            check(cancel)?;
            if !f.is_async && program.closure_entry(FunctionRef::new(id)).is_some() {
                let signature = (f.signature.params.as_slice(), &f.signature.result);
                let group = targets.closures.entry(signature).or_default();
                if group.len() <= DISPATCH_LIMIT {
                    group.push(id as u32);
                }
            }
        }
        for supplier in program.suppliers() {
            check(cancel)?;
            let Some(supplier) = supplier else { continue };
            let group = targets
                .interfaces
                .entry(&supplier.abi.interface)
                .or_default();
            if group.len() <= DISPATCH_LIMIT {
                group.push(supplier);
            }
        }
    }
    // Disable summary substitution only after indexing dynamic targets.
    // The ordinary image still receives its guarded machine candidates.
    #[cfg(feature = "jit-call-controls")]
    let calls = if env::var_os("KAGARI_JIT_NO_SUMMARY").is_some() {
        CallPolicy::Canonical
    } else {
        calls
    };
    let mut image = (0..program.body_count())
        .map(|index| project_with(program, FunctionRef::new(index), calls, &targets, cancel))
        .collect::<Result<Vec<_>, _>>()?;
    if !targets.closures.is_empty() {
        dispatch::specialize(program, &mut image, &targets, cancel)?;
    }
    Ok(image)
}

/// Project a synchronous body. The scalar ingress prefix keeps Compact order:
/// captures first, then materialized scalar parameters in signature order,
/// followed by the scalar components of each grouped parameter.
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

// Stable across publication, including when a new application first
// takes the address of an existing method. The verifier requires an
// authored impl method or an intrinsic bridge at each script ordinal.
fn scalar_receiver(function: &CompactFunction) -> bool {
    let id = &function.identity;
    let method = match id.generated.as_deref() {
        None => id.declaration.kind() == Some(DefinitionKind::Method),
        Some(entry) => matches!(entry, GeneratedEntry::BridgeWrapper(_)),
    };
    method
        && function
            .signature
            .params
            .first()
            .is_some_and(|ty| !ty.is_never() && SlotBank::for_value(ty) == SlotBank::Scalar)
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
    // Bound this optional native candidate before allocating SSA tables.
    // Compact verification and execution limits are independent.
    if !flow.native_candidate() {
        return Ok(None);
    }
    let param_count = flow.inputs[1] as usize;
    let iteration = program.iteration(id);
    let groups = program.groups(id);
    let Some(slots) = groups::slots(
        &function.scalars,
        param_count,
        iteration.map_or(&[], Iteration::locals),
        groups,
        cancel,
    )?
    else {
        return Ok(None);
    };
    let outgoing_scalars = usize::from(groups.map_or(function.max_out_scalars, Groups::outgoing));
    let owner = program.owner_module(id).ok_or_else(invalid)?;
    let constants = &program
        .program()
        .modules
        .get(owner.index())
        .ok_or_else(invalid)?
        .constants;
    let code = program.instructions(id).ok_or_else(invalid)?;
    let projection = Projection {
        definitions: Definitions::new(flow, slots.len(), function.refs.len(), outgoing_scalars),
        flow,
        groups,
        iteration,
        targets,
        calls,
        managed: Layouts::new(program, owner, function),
        program,
        code,
        constants,
        function,
        self_tail_calls: program.self_tail_calls(id).ok_or_else(invalid)?,
        slots: &slots,
        has_roots: !function.refs.is_empty() || function.max_out_refs != 0,
        id,
        cancel,
    };
    let Some((blocks, ssa)) = projection.blocks(function.refs.len())? else {
        return Ok(None);
    };
    check(cancel)?;
    Ok(Some(JitBody {
        group_result: groups.and_then(Groups::result).map(|layout| GroupResult {
            words: layout.types().map(builtin_representation),
            root: layout.has_root(),
        }),
        export_leaf: None,
        scalar_receiver: scalar_receiver(function),
        ssa,
        overflow: program.program().overflow,
        slots,
        param_count,
        refs: function.refs.clone().into_boxed_slice(),
        ref_count: flow.inputs[0] as usize,
        outgoing_refs: usize::from(function.max_out_refs),
        outgoing_scalars,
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
    definitions: Definitions,
    flow: &'a VerifiedFlow,
    groups: Option<&'a Groups>,
    iteration: Option<&'a Iteration>,
    targets: &'a Targets<'a>,
    managed: Layouts<'a>,
    calls: CallPolicy,
    program: &'a VerifiedCompactProgram,
    code: &'a [DecodedInstruction],
    constants: &'a [TypedConstant],
    function: &'a CompactFunction,
    self_tail_calls: &'a [SelfTailCall],
    slots: &'a [ValueType],
    has_roots: bool,
    id: FunctionRef,
    cancel: &'a CancellationToken,
}

impl Projection<'_> {
    fn switch(&self, index: u32) -> Result<&SwitchTable, ProjectionError> {
        self.function
            .switches
            .get(index as usize)
            .ok_or(ProjectionError::Function(self.id))
    }

    fn binding(&self, pc: usize, op: &JitInstruction) -> Option<JitInstruction> {
        let (root, length) = extent::length(op)?;
        (self.program.reference_fact(self.id, pc as u32) == Some(ReferenceFact::Array))
            .then_some(JitInstruction::BindArrayLength { root, length })
    }

    fn blocks(
        mut self,
        locals: usize,
    ) -> Result<Option<(Vec<JitBlock>, NativeSsa)>, ProjectionError> {
        let mut starts = BlockStarts {
            starts: vec![None; self.flow.len()],
            pending: VecDeque::new(),
            count: 0,
        };
        starts.include(0);
        let mut blocks = Vec::new();
        let mut indexed = false;
        let mut budget = EXPANSION_LIMIT;
        while let Some(item) = starts.pending.pop_front() {
            check(self.cancel)?;
            self.definitions.enter(blocks.len());
            let block = match item {
                Pending::Source(index) => index,
                Pending::Residual(mut block) => {
                    self.definitions.terminator(&mut block.terminator);
                    blocks.push(*block);
                    continue;
                }
            };
            let staged_entry = self.flow.staged_entry(block);
            let mut instructions = Vec::new();
            let range = self.flow.operations(block);
            let edges = self.flow.successors(block);
            let end = range.end - 1;
            let explicit = self.terminator(end, edges, &mut starts)?;
            let limit = if explicit.is_some() { end } else { range.end };
            for index in range.start..limit {
                check(self.cancel)?;
                let mut instruction = self.code[index];
                if let Some(action) = self.iteration.and_then(|plan| plan.action(index)) {
                    iteration::project(
                        action,
                        instruction.start_pc,
                        &mut self.definitions,
                        &mut instructions,
                    );
                    continue;
                }
                let action = self.groups.and_then(|plan| plan.action(index));
                let group_result = match action {
                    Some(
                        Action::RelocateStage { .. }
                        | Action::Window { .. }
                        | Action::WideArray { .. }
                        | Action::WideLiteral { .. },
                    ) => None,
                    Some(Action::WideBuffer { result, .. }) => result.map(|home| {
                        let tag = u32::from(home);
                        JitSlot::Group(ScalarGroup::Two([tag, tag + 1]), None)
                    }),
                    Some(Action::Call {
                        result, managed, ..
                    }) => {
                        if let Some(view) = managed {
                            let Operands::CallDirect { target, .. } = &mut instruction.operands
                            else {
                                unreachable!("managed direct view")
                            };
                            *target = view.index() as u32;
                        }
                        result.map(|start| {
                            let Operands::CallDirect { target, .. } = instruction.operands else {
                                unreachable!("verified group call")
                            };
                            let layout = self
                                .program
                                .groups(FunctionRef::new(target as usize))
                                .and_then(Groups::result)
                                .expect("verified call layout");
                            let root = match self.flow.operands.operations[index].write {
                                Some(Slot::Root(r)) => Some(u32::from(r)),
                                _ => None,
                            };
                            groups::slot(start, layout, root)
                        })
                    }
                    Some(action) => {
                        self.project_group(index, action, &mut instructions);
                        continue;
                    }
                    None => None,
                };
                let self_tail = instruction.opcode == Opcode::CallDirect
                    && self
                        .self_tail_calls
                        .binary_search_by_key(&instruction.start_pc, |site| site.call_pc)
                        .is_ok();
                let operation = &self.flow.operands.operations[index];
                let args = match &operation.outgoing {
                    Outgoing::Unchanged | Outgoing::Clean => CallArgs::default(),
                    Outgoing::Move(slot) => {
                        let src = operation.reads[0].expect("verified outgoing move");
                        instructions.extend(self.definitions.stage(*slot, src));
                        continue;
                    }
                    Outgoing::Consume { id, .. } => {
                        let (window, inputs) = self.flow.operands.window(*id);
                        self.definitions
                            .consume(&mut instructions, window, inputs, self.cancel)?
                    }
                    Outgoing::LocalRefs(range) => {
                        self.definitions.local_refs(range.clone(), self.cancel)?
                    }
                };
                let projection = match action {
                    Some(Action::Window { .. }) => {
                        self.managed.constructor(instruction, args, true)
                    }
                    Some(Action::WideArray { home }) => {
                        Some(self.managed.wide_array(instruction, home))
                    }
                    Some(Action::WideLiteral { base }) => {
                        let Operands::MakeArray { count, dst, .. } = instruction.operands else {
                            unreachable!("verified wide literal")
                        };
                        let args = if matches!(operation.outgoing, Outgoing::Clean) {
                            self.definitions.local_pairs(base, count, self.cancel)?
                        } else {
                            args
                        };
                        Some(JitInstruction::Construct(Constructor {
                            pc: instruction.start_pc as u32,
                            dst,
                            kind: ConstructorKind::WideArray,
                            requires_host_check: false,
                            args,
                        }))
                    }
                    _ => self.instruction(instruction, operation, args, self_tail, group_result)?,
                };
                let Some(mut projected) = projection else {
                    return Ok(None);
                };
                if let JitInstruction::Call(call) = projected {
                    projected = self.plan_call(index, call, &mut instructions, &mut budget);
                }
                if let JitInstruction::Field { ref mut prior, .. } = projected {
                    *prior = self.program.reused_scalar(self.id, index);
                }
                indexed |= matches!(projected, JitInstruction::Array { .. });
                self.definitions.instruction(&mut projected);
                let binding = self.binding(instruction.start_pc, &projected);
                instructions.push(projected);
                if let Some(binding) = binding {
                    instructions.push(binding);
                }
            }
            if let Some(Action::ReturnEmpty { tag }) = self.groups.and_then(|plan| plan.action(end))
            {
                let Operands::A { a: dst } = self.code[end].operands else {
                    unreachable!("verified return")
                };
                let mut empty = JitInstruction::Enum {
                    pc: self.code[end].start_pc,
                    dst,
                    operation: EnumOp::Immediate { tag },
                };
                self.definitions.instruction(&mut empty);
                instructions.push(empty);
            }
            let mut terminator = explicit.unwrap_or_else(|| ScalarTerminator::Jump {
                target: starts.include(edges[0] as usize),
                kind: JumpKind::Fallthrough,
            });
            if self.iteration.is_some()
                && let ScalarTerminator::Jump {
                    kind: JumpKind::BackEdge(pc),
                    ..
                } = terminator
                && let Some(rotated) =
                    self.iteration_latch(edges[0] as usize, pc, &mut instructions, &mut starts)
            {
                terminator = rotated;
            }
            self.definitions.terminator(&mut terminator);
            blocks.push(JitBlock {
                parameters: Default::default(),
                staged_entry,
                instructions,
                terminator,
            });
        }
        let mut ssa = self.definitions.finish(&mut blocks, self.cancel)?;
        ssa.local_roots = roots::derive(self.flow, self.code, locals, true, self.cancel)
            .map_err(|_| ProjectionError::Cancelled)?;
        if indexed && self.flow.creates_arrays {
            extent::derive(&mut blocks, &ssa, self.flow.work, self.cancel)?;
        }
        Ok(Some((blocks, ssa)))
    }

    fn terminator(
        &mut self,
        index: usize,
        edges: &[u32],
        starts: &mut BlockStarts,
    ) -> Result<Option<ScalarTerminator>, ProjectionError> {
        let instruction = self.code[index];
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
                    kind: if back {
                        JumpKind::BackEdge(pc)
                    } else {
                        JumpKind::Forward
                    },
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
                pc: pc as u32,
                index,
                next: index,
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
                value: match self.groups.and_then(|plan| plan.action(index)) {
                    Some(Action::Return { src, root }) => groups::slot(
                        src,
                        self.groups
                            .and_then(Groups::result)
                            .expect("verified return layout"),
                        root,
                    ),
                    _ => JitSlot::Root(a),
                },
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
        let staged_entry = self.flow.staged_entry(default);
        // A hit writes the selected locals and a miss keeps their
        // incoming values. Give parallel edges distinct predecessors.
        let parallel = default == join;
        let default = starts.include(default);
        let residual = if !other.is_empty() {
            for (_, start) in &mut other {
                check(self.cancel)?;
                *start = starts.include(*start);
            }
            Some(ScalarTerminator::Switch {
                slot,
                cases: other,
                default,
            })
        } else if parallel {
            Some(ScalarTerminator::Jump {
                target: default,
                kind: JumpKind::Forward,
            })
        } else {
            None
        };
        let default = residual.map_or(default, |terminator| {
            starts.schedule(Pending::Residual(Box::new(JitBlock {
                parameters: Default::default(),
                staged_entry,
                instructions: Vec::new(),
                terminator,
            })))
        });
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
        operation: &Operation,
        args: CallArgs,
        self_tail: bool,
        group_result: Option<JitSlot>,
    ) -> Result<Option<JitInstruction>, ProjectionError> {
        let pc = instruction.start_pc;
        let call = |target| {
            JitInstruction::Call(CallSite {
                pc: pc as u32,
                self_tail,
                target,
                args,
                result: group_result.unwrap_or_else(|| local(operation.write)),
            })
        };
        Ok(Some(match (instruction.opcode, instruction.operands) {
            (Opcode::LoadImmI | Opcode::LoadConst | Opcode::LoadConstWide, _) => {
                let (dst, bits) = constant(self.constants, instruction)
                    .ok_or(ProjectionError::Function(self.id))?;
                JitInstruction::Constant { dst, bits }
            }
            (Opcode::LoadStaticRef, Operands::Index { reg, .. }) => JitInstruction::StaticRoot {
                pc,
                dst: reg,
                slot: None,
            },
            (Opcode::MoveScalar, Operands::Ab { a, b }) => JitInstruction::Copy { dst: a, src: b },
            (Opcode::HashValue, Operands::Abc { a: dst, b: src, c }) => {
                let input = HashInput::decode(c).ok_or(ProjectionError::Function(self.id))?;
                // Only the execution contract selects the polling adapter.
                if !EXECUTION_CANCELLATION
                    && let HashInput::Scalar(ty) = input
                    && let Some(kind) = ScalarHash::for_slot(builtin_representation(ty))
                {
                    JitInstruction::Hash { dst, src, kind }
                } else {
                    effect(pc, operation)
                }
            }
            (Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef, _) => {
                let (Some(Slot::Root(dst)), Some(Slot::Scalar(count))) =
                    (operation.write, operation.reads[1])
                else {
                    unreachable!("verified array repeat")
                };
                JitInstruction::ArrayRepeat {
                    pc,
                    storage: self.managed.array_storage(dst.into()),
                    dst: dst.into(),
                    value: local(operation.reads[0]),
                    count: count.into(),
                }
            }
            (Opcode::StrConcatN, _) => {
                let (Some(Slot::Root(dst)), Some(Slot::Root(temporary))) =
                    (operation.write, operation.temporary)
                else {
                    unreachable!("verified concatenation")
                };
                JitInstruction::Concat {
                    pc,
                    dst: dst.into(),
                    temporary: temporary.into(),
                    args,
                }
            }
            (Opcode::MoveRef, Operands::Ab { a, b }) => JitInstruction::CopyRoot { dst: a, src: b },
            (
                opcode @ (Opcode::CallDirect | Opcode::CallHelper),
                Operands::CallDirect { target, .. },
            ) => {
                let binding = if opcode == Opcode::CallDirect {
                    CallTarget::Current(target)
                } else {
                    CallTarget::Helper(target)
                };
                call(binding)
            }
            (Opcode::CallNative, Operands::CallNative { import, .. }) => {
                call(CallTarget::Native(import))
            }
            (Opcode::CallClosure, Operands::CallClosure { receiver, .. }) => {
                call(CallTarget::Closure(receiver))
            }
            (
                Opcode::CallInterface,
                Operands::CallInterface {
                    receiver, contract, ..
                },
            ) => {
                let Outgoing::Consume { ancestor, .. } = operation.outgoing else {
                    unreachable!("verified interface consumer");
                };
                call(CallTarget::Interface {
                    receiver,
                    ancestor,
                    method: self.function.interface_calls[contract as usize].method_slot,
                })
            }
            _ => {
                if let Some(access) = self.managed.project(instruction, self.cancel)? {
                    access
                } else if let Some(constructor) = self.managed.constructor(instruction, args, false)
                {
                    constructor
                } else if frame_effect(instruction.opcode) {
                    effect(pc, operation)
                } else {
                    return Ok(project_numeric(instruction));
                }
            }
        }))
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
            | Opcode::ArrayGetRef
            | Opcode::ArraySetRef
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
            | Opcode::StoreStaticRef
            | Opcode::HostGetFieldRef
            | Opcode::HostSetFieldRef
            | Opcode::StringPartsJoin
            | Opcode::GetTupleFieldRef
            | Opcode::GetStructFieldRef
            | Opcode::GetEnumPayloadRef
            | Opcode::SetStructFieldRef
    )
}

fn local(slot: Option<Slot>) -> JitSlot {
    match slot {
        None => JitSlot::Empty,
        Some(Slot::Scalar(slot)) => JitSlot::Scalar(slot.into()),
        Some(Slot::Root(slot)) => JitSlot::Root(slot.into()),
    }
}

fn effect(pc: usize, op: &Operation) -> JitInstruction {
    JitInstruction::Effect {
        pc: pc as u32,
        inputs: op.reads.map(local),
        output: local(op.write),
    }
}

fn project_numeric(instruction: DecodedInstruction) -> Option<JitInstruction> {
    let numeric = scalar_operation(instruction)?;
    Some(JitInstruction::Numeric {
        fits: false,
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
