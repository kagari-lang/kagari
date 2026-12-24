//! Project sealed Compact bodies into the synchronous JIT contract.

mod calls;
mod dispatch;
mod groups;
mod iteration;
mod managed;

#[cfg(test)]
mod tests;

use self::managed::Layouts;
use super::{
    RootMaps, check,
    scalar::{ProjectionError, Rejection, constant},
    ssa::definitions::Definitions,
};
use crate::{
    program::{CompactFunction, SwitchTable, TypedConstant, contract::BodyRole},
    verify::{
        SelfTailCall, VerifiedCompactProgram, VerifyError,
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
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{SlotBank, ValueType, builtin_representation},
    },
    ids::FunctionRef,
    jit::{
        BodyLayouts, CallArgs, CallSite, CallTarget, Constructor, ConstructorKind, EnumOp,
        GroupResult, JitBlock, JitBody, JitEntry, JitImage, JitInstruction, JitSlot, JitTrap,
        JumpKind, NativeSsa, PollSite, ScalarCondition, ScalarOperand, ScalarTerminator, Selection,
    },
    protocol_exec::hashing::ScalarHash,
    roots::LocalRoots,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

/// Policy for a single preparation. The observer borrows the sealed input
/// only while the rejection is reported. Optional misses leave sparse slots.
#[derive(Clone, Copy, Default)]
pub struct ProjectionRequest {
    /// Required entry in this product's wire numbering, if any.
    pub required: Option<FunctionRef>,
    pub on_rejection: Option<fn(FunctionRef, &CompactFunction, Rejection)>,
}

/// Execution inputs indexed by supplied body, excluding installed references.
/// The VM always traces the original local bank, including for bodies whose
/// private native placement retires some reference lanes.
pub struct ProjectionFacts {
    pub projected: Vec<Option<JitBody>>,
    pub local_roots: Vec<Option<Arc<LocalRoots>>>,
}

impl ProjectionFacts {
    /// Extract roots before releasing verified flow. When placement agrees,
    /// reuse a projected or mounted map from this same checked product.
    pub fn prepare(
        product: &VerifiedCompactProgram,
        jit: Option<ProjectionRequest>,
        aot: Option<&JitImage>,
        cancel: &CancellationToken,
    ) -> Result<Self, ProjectionError> {
        cancel.check()?;
        let mut maps = RootMaps::default();
        let projected = if let Some(request) = jit {
            project_bodies(product, request, &mut maps, cancel)?
        } else {
            Vec::new()
        };
        let mut local_roots = Vec::new();
        local_roots
            .try_reserve_exact(product.body_count())
            .map_err(|_| ProjectionError::Allocation("local root maps"))?;
        for (index, body) in product.program().functions.iter().enumerate() {
            cancel.check()?;
            if body.refs.is_empty() || body.role == BodyRole::Resume {
                local_roots.push(None);
                continue;
            }
            let wire = FunctionRef::new(index);
            let prepared = if product.groups(wire).is_some() {
                None
            } else if let Some(image) = aot {
                image.entry(index).and_then(JitEntry::local_roots)
            } else {
                projected
                    .get(index)
                    .and_then(Option::as_ref)
                    .and_then(|body| body.ssa.local_roots.as_ref())
                    .map(|facts| &facts.map)
            };
            local_roots.push(match prepared {
                Some(map) => Some(Arc::clone(map)),
                None => product
                    .local_roots(wire, cancel)
                    .map_err(|error| match error {
                        VerifyError::Cancelled => ProjectionError::Cancelled,
                        error => ProjectionError::Roots(error),
                    })?
                    .map(|mut map| {
                        maps.share(&mut map);
                        map
                    }),
            });
        }
        Ok(Self {
            projected,
            local_roots,
        })
    }
}

#[derive(Default)]
struct Targets<'a> {
    closures: HashMap<(&'a [Ty], &'a Ty), Vec<u32>>,
}

const DISPATCH_LIMIT: usize = 8;

/// Temporary indexes for the exact image. Keep one extra entry per group
/// so a truncated set can never prove a substitution.
pub fn project_image(
    program: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<Vec<Option<JitBody>>, ProjectionError> {
    project_bodies(
        program,
        ProjectionRequest::default(),
        &mut RootMaps::default(),
        cancel,
    )
}

fn project_bodies(
    program: &VerifiedCompactProgram,
    request: ProjectionRequest,
    maps: &mut RootMaps,
    cancel: &CancellationToken,
) -> Result<Vec<Option<JitBody>>, ProjectionError> {
    check(cancel)?;
    let functions = &program.program().functions;
    let mut targets = Targets::default();
    for (id, f) in functions.iter().enumerate() {
        check(cancel)?;
        if f.role != BodyRole::Resume && program.closure_entry(FunctionRef::new(id)).is_some() {
            let signature = (f.signature.params.as_slice(), &f.signature.result);
            let group = targets.closures.entry(signature).or_default();
            if group.len() <= DISPATCH_LIMIT {
                group.push(id as u32);
            }
        }
    }
    let mut image = Vec::new();
    image
        .try_reserve_exact(program.body_count())
        .map_err(|_| ProjectionError::Allocation("JIT bodies"))?;
    for (index, function) in functions.iter().take(program.body_count()).enumerate() {
        let id = FunctionRef::new(index);
        image.push(match project(program, id, cancel) {
            Ok(mut body) => {
                if let Some(facts) = &mut body.ssa.local_roots {
                    maps.share(&mut facts.map);
                }
                Some(body)
            }
            Err(error @ ProjectionError::Unsupported { reason, .. }) => {
                if let Some(report) = request.on_rejection {
                    report(id, function, reason);
                }
                if request.required == Some(id) {
                    return Err(error);
                }
                None
            }
            Err(error) => return Err(error),
        });
    }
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
/// instructions report their opcode and word PC. Unreachable operations
/// still count towards the initial workspace budget.
/// Direct and exact helper calls do not require a projectable callee. Runtime
/// resolves the call at its original PC from the caller's lease.
///
/// Fault and poll PCs are Compact word starts. Returns record their own PC without
/// polling. For `ForLoop`, it commits the successful step before
/// testing and polling the taken back edge, whose origin is the offset word.
///
/// Only `ProjectionError::Unsupported` permits interpreter fallback.
pub fn project(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    cancel: &CancellationToken,
) -> Result<JitBody, ProjectionError> {
    check(cancel)?;
    let invalid = || ProjectionError::Function(id);
    let function = program.function(id).ok_or_else(invalid)?;
    let pc_limit = if EXECUTION_CANCELLATION {
        PollSite::PC_LIMIT
    } else {
        JitTrap::PC_LIMIT
    };
    let reject = |reason| ProjectionError::Unsupported {
        function: id,
        reason,
    };
    if function.role == BodyRole::Resume {
        return Err(reject(Rejection::Resume));
    }
    if function.words.len() > pc_limit {
        return Err(reject(Rejection::WordPc));
    }
    let flow = program.flow(id);
    // Bound this optional native candidate before allocating SSA tables.
    // Compact verification and execution limits are independent.
    if let Some(resource) = flow.exceeded_native_budget() {
        return Err(reject(Rejection::Budget(resource)));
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
        return Err(reject(Rejection::ScalarCarrier));
    };
    let outgoing_scalars = usize::from(groups.map_or(function.max_out_scalars, Groups::outgoing));
    let owner = program.owner_module(id).ok_or_else(invalid)?;
    let constants = &program
        .program()
        .modules
        .get(owner.index())
        .ok_or_else(invalid)?
        .constants;
    let code = program.native_instructions(id).ok_or_else(invalid)?;
    let projection = Projection {
        definitions: Definitions::new(flow, slots.len(), function.refs.len(), outgoing_scalars),
        flow,
        groups,
        iteration,
        managed: Layouts::new(program, owner, function),
        program,
        code,
        constants,
        function,
        self_tail_calls: program.self_tail_calls(id).ok_or_else(invalid)?,
        slots: &slots,
        id,
        cancel,
    };
    let (blocks, mut ssa) = projection.blocks(owner.index() as u64)?;
    check(cancel)?;
    if program
        .applications
        .get(&function.signature.result)
        .is_some()
        || function
            .refs
            .iter()
            .any(|ty| program.applications.get(ty.semantic_type()).is_some())
    {
        ssa.applications = Some(
            BodyLayouts {
                values: program.applications.clone(),
                groups: groups
                    .map_or_else(Default::default, |g| g.homes.clone().into_boxed_slice()),
            }
            .into(),
        );
    }
    Ok(JitBody {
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
    })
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
    managed: Layouts<'a>,
    program: &'a VerifiedCompactProgram,
    code: &'a [DecodedInstruction],
    constants: &'a [TypedConstant],
    function: &'a CompactFunction,
    self_tail_calls: &'a [SelfTailCall],
    slots: &'a [ValueType],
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
        let (root, length) = op.array_length()?;
        self.program
            .binds_length(self.id, pc as u32)
            .then_some(JitInstruction::BindArrayLength { root, length })
    }

    fn blocks(mut self, owner: u64) -> Result<(Vec<JitBlock>, NativeSsa), ProjectionError> {
        let mut starts = BlockStarts {
            starts: vec![None; self.flow.len()],
            pending: VecDeque::new(),
            count: 0,
        };
        starts.include(0);
        let mut blocks = Vec::new();
        blocks
            .try_reserve_exact(self.flow.len())
            .map_err(|_| ProjectionError::Allocation("JIT blocks"))?;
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
                let instruction = self.code[index];
                if let Some(action) = self.iteration.and_then(|plan| plan.action(index)) {
                    if instruction.opcode == Opcode::CallDirect {
                        instructions.push(JitInstruction::Poll {
                            pc: instruction.start_pc,
                        });
                    }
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
                        Action::Window { .. }
                        | Action::ArrayGroup { .. }
                        | Action::ArrayLiteral { .. },
                    ) => None,
                    Some(Action::BufferGroup { result, .. } | Action::Call { result, .. }) => {
                        result.map(|home| {
                            let root = match self.flow.operands.operations[index].write {
                                Some(Slot::Root(r)) => Some(u32::from(r)),
                                _ => None,
                            };
                            groups::slot(u32::from(home.first), home.layout, root)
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
                    Some(Action::ArrayGroup { home, layout }) => Some(
                        self.managed
                            .group_array(instruction, groups::components(home, layout)),
                    ),
                    Some(Action::ArrayLiteral { base, local_words }) => {
                        let Operands::MakeArray { dst, count, .. } = instruction.operands else {
                            unreachable!("verified grouped literal")
                        };
                        let args = if let Some(count) = local_words {
                            self.definitions.local_elements(base, count, self.cancel)?
                        } else {
                            args
                        };
                        Some(JitInstruction::Construct(Constructor {
                            pc: instruction.start_pc as u32,
                            dst,
                            kind: ConstructorKind::GroupArray {
                                count: count.try_into().expect("budgeted literal"),
                            },
                            requires_host_check: false,
                            args,
                        }))
                    }
                    _ => self.instruction(instruction, operation, args, self_tail, group_result)?,
                };
                let Some(mut projected) = projection else {
                    return Err(ProjectionError::Unsupported {
                        function: self.id,
                        reason: Rejection::Instruction {
                            pc: instruction.start_pc,
                            opcode: instruction.opcode,
                        },
                    });
                };
                if let JitInstruction::Call(call) = projected {
                    projected = self.plan_call(index, call);
                }
                self.definitions.instruction(&mut projected);
                let binding = self.binding(instruction.start_pc, &projected);
                if matches!(projected, JitInstruction::Hash { .. }) {
                    // A scalar hash keeps the same entry and exit checks as
                    // the finite Runtime operation, before publishing it.
                    let pc = instruction.start_pc;
                    instructions.extend([
                        JitInstruction::Poll { pc },
                        projected,
                        JitInstruction::Poll { pc },
                    ]);
                } else {
                    instructions.push(projected);
                }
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
            self.definitions.terminator(&mut terminator);
            // Staging moves disappear and grouped operations can expand.
            // Only the finished block gives the size kept by cold JIT inputs.
            instructions.shrink_to_fit();
            blocks.push(JitBlock {
                parameters: Default::default(),
                staged_entry,
                instructions,
                terminator,
            });
        }
        // Folding can replace many source blocks with a single selection.
        // Cold inputs retain the emitted graph after projection scratch is gone.
        blocks.shrink_to_fit();
        let mut ssa = self.definitions.finish(&mut blocks, self.cancel)?;
        ssa.literal_owner = self.managed.has_literals.then_some(owner);
        ssa.local_roots = roots::derive(self.flow, self.code, self.function, true, self.cancel)
            .map_err(|error| match error {
                VerifyError::Cancelled => ProjectionError::Cancelled,
                VerifyError::Limit(_) => ProjectionError::Unsupported {
                    function: self.id,
                    reason: Rejection::Budget("local roots"),
                },
                error => ProjectionError::Roots(error),
            })?;
        Ok((blocks, ssa))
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
            (Opcode::Switch, Operands::Index { reg, index: table }) => {
                let switch = self.switch(table)?;
                let default = edges[0] as usize;
                let mut cases = Vec::with_capacity(switch.cases.len());
                let mut low = (i32::MAX, usize::MAX);
                for (case, target) in switch
                    .cases
                    .iter()
                    .zip(self.flow.switch_cases(index, edges))
                {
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
        let projected = match instruction.opcode {
            Opcode::LoadImmI | Opcode::LoadConst | Opcode::LoadConstWide => {
                let (dst, bits) = constant(self.constants, instruction)
                    .ok_or(ProjectionError::Function(self.id))?;
                JitInstruction::Constant { dst, bits }
            }
            Opcode::LoadStaticRef => {
                let Operands::Index { reg, .. } = instruction.operands else {
                    unreachable!("verified operands")
                };
                JitInstruction::StaticRoot {
                    pc,
                    dst: reg,
                    slot: None,
                }
            }
            Opcode::MoveScalar => {
                let Operands::Ab { a, b } = instruction.operands else {
                    unreachable!("verified operands")
                };
                JitInstruction::Copy { dst: a, src: b }
            }
            Opcode::HashValue => {
                let Operands::Abc { a: dst, b: src, c } = instruction.operands else {
                    unreachable!("verified operands")
                };
                let input = HashInput::decode(c).ok_or(ProjectionError::Function(self.id))?;
                if let HashInput::Scalar(ty) = input
                    && let Some(kind) = ScalarHash::for_slot(builtin_representation(ty))
                {
                    JitInstruction::Hash { dst, src, kind }
                } else {
                    effect(pc, operation)
                }
            }
            Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef => {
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
            Opcode::StrConcatN => {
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
            Opcode::MoveRef => {
                let Operands::Ab { a, b } = instruction.operands else {
                    unreachable!("verified operands")
                };
                JitInstruction::CopyRoot { dst: a, src: b }
            }
            opcode @ (Opcode::CallDirect | Opcode::CallHelper) => {
                let Operands::CallDirect { target, .. } = instruction.operands else {
                    unreachable!("verified operands")
                };
                let binding = if opcode == Opcode::CallDirect {
                    CallTarget::Current(target)
                } else {
                    CallTarget::Helper(target)
                };
                call(binding)
            }
            Opcode::CallNative => {
                let Operands::CallNative { import, .. } = instruction.operands else {
                    unreachable!("verified operands")
                };
                call(CallTarget::Native(import))
            }
            Opcode::CallClosure => {
                let Operands::CallClosure { receiver, .. } = instruction.operands else {
                    unreachable!("verified operands")
                };
                call(CallTarget::Closure(receiver))
            }
            Opcode::CallInterface => {
                let Operands::CallInterface {
                    receiver, contract, ..
                } = instruction.operands
                else {
                    unreachable!("verified operands")
                };
                let Outgoing::Consume { ancestor, .. } = operation.outgoing else {
                    unreachable!("verified interface consumer");
                };
                call(CallTarget::Interface {
                    receiver,
                    implementation: None,
                    ancestor,
                    method: self.function.interface_calls[contract as usize].method_slot,
                })
            }
            // Only verified local operations may use the rooted frame adapter.
            // A failed managed specialization still has the same Runtime semantics.
            Opcode::ArrayGetRef
            | Opcode::ArrayGetScalar
            | Opcode::ArraySetRef
            | Opcode::ArraySetScalar
            | Opcode::DisplayString
            | Opcode::EnumTag
            | Opcode::FormatBuiltin
            | Opcode::GetEnumPayloadRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::GetStructFieldRef
            | Opcode::GetStructFieldScalar
            | Opcode::GetTupleFieldRef
            | Opcode::GetTupleFieldScalar
            | Opcode::HostGetFieldRef
            | Opcode::HostGetFieldScalar
            | Opcode::HostSetFieldRef
            | Opcode::HostSetFieldScalar
            | Opcode::IdentityEq
            | Opcode::IdentityNotEq
            | Opcode::LoadStaticScalar
            | Opcode::LoadString
            | Opcode::LoadStringWide
            | Opcode::MakeCellRef
            | Opcode::MakeCellScalar
            | Opcode::MakeInterface
            | Opcode::MakeRange
            | Opcode::RangeBound
            | Opcode::ReadCellRef
            | Opcode::ReadCellScalar
            | Opcode::SetStructFieldRef
            | Opcode::SetStructFieldScalar
            | Opcode::StoreStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StringEq
            | Opcode::StringNotEq
            | Opcode::StringPartsJoin
            | Opcode::TestEnumVariant
            | Opcode::UpcastInterface
            | Opcode::WriteCellRef
            | Opcode::WriteCellScalar => self
                .managed
                .project(instruction, self.cancel)?
                .unwrap_or_else(|| effect(pc, operation)),
            Opcode::MakeFuture
            | Opcode::MakeStruct
            | Opcode::MakeEnum
            | Opcode::MakeClosure
            | Opcode::MakeArrayScalar
            | Opcode::MakeArrayRef
            | Opcode::MakeTuple => return Ok(self.managed.constructor(instruction, args, false)),
            Opcode::AddI32
            | Opcode::SubI32
            | Opcode::MulI32
            | Opcode::AddI64
            | Opcode::SubI64
            | Opcode::EqI32
            | Opcode::LtI32
            | Opcode::LtI64
            | Opcode::AddI32Imm
            | Opcode::SubI32Imm
            | Opcode::MulI32Imm
            | Opcode::RemI32Imm
            | Opcode::NumericUnary
            | Opcode::NumericConvert
            | Opcode::NumericBinary
            | Opcode::NumericBinaryImm => return Ok(project_numeric(instruction)),
            // Terminators and staging moves were consumed by the block builder.
            // Metadata, reserved words and Await cannot occur here in a verified sync body.
            Opcode::Jump
            | Opcode::JumpLong
            | Opcode::JumpBack
            | Opcode::JumpBackLong
            | Opcode::JumpIfTrue
            | Opcode::JumpIfTrueLong
            | Opcode::JumpIfFalse
            | Opcode::JumpIfFalseLong
            | Opcode::JumpIfLtI32
            | Opcode::JumpIfEqI32
            | Opcode::JumpIfLtI32Imm
            | Opcode::Switch
            | Opcode::ForLoopI32
            | Opcode::ForLoopI64
            | Opcode::ForLoopNeI32
            | Opcode::ForLoopNeI64
            | Opcode::ReturnScalar
            | Opcode::ReturnRef
            | Opcode::ReturnUnit
            | Opcode::Trap
            | Opcode::MoveToOutRef
            | Opcode::MoveToOutScalar
            | Opcode::Wide
            | Opcode::CaptureRef
            | Opcode::CaptureScalar
            | Opcode::AddI64Imm
            | Opcode::SubI64Imm
            | Opcode::Await => return Ok(None),
        };
        Ok(Some(projected))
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

// An ordinary target can become a dispatch target without changing its
// executable signature. Its first materialized parameter fixes the receiver bank.
fn scalar_receiver(function: &CompactFunction) -> bool {
    function.role == BodyRole::Ordinary
        && function
            .signature
            .params
            .first()
            .is_some_and(|ty| !ty.is_never() && SlotBank::for_value(ty) == SlotBank::Scalar)
}
