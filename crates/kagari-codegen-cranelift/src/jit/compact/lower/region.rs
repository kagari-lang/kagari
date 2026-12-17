//! Substitute bounded control flow before emitting any call protocol.
//! Speculative misses rejoin the uncommitted call. Complete regions
//! commit in order and retain the exact source of a terminal failure.
use super::{
    BodyLowering, Captures, Root,
    flow::{Edge, EnumValue, Flow},
};
use crate::{
    internal_error,
    jit::compact::{
        banks::root_window,
        plan::{Path, block_order},
    },
};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_frontend::Variable;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::guards::VariantBranch, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::representation::ValueType,
    heap,
    jit::{DirectCall, JitInstruction, JitSlot, ScalarTerminator},
    layout::transport::ScalarGroup,
};
use std::{collections::BTreeMap, mem, ops::Range, vec};

// Successful exits define the caller's typed variable directly. A root
// stays private until the caller's root window has been restored.
#[derive(Clone, Copy)]
enum Destination {
    Unit,
    Scalar(ValueType, Variable),
    Group(ScalarGroup<u32>, Option<(u32, Variable)>),
    Root(u32, Variable),
    Fields(Option<u32>, usize),
}

#[derive(Clone, Copy)]
pub(super) enum Failure {
    Replay(ir::Block),
    Trap { exit: ir::Block, caller_pc: usize },
}

pub(super) struct Region {
    pub(super) failure: Failure,
    pub(super) target: usize,
    pub(super) caller: Option<u32>,
    // Compile-time only. Values and guards are emitted in program order.
    // Writes commit in order before a return or a proven infallible suffix.
    writes: Vec<(ir::Value, i32, ir::Value, MemFlagsData)>,
}

// A complete expansion may enter the caller on two distinct edges.
// Keep the test and the scalar payload bound to their own SSA definitions.
// The original root still serves every opaque use and publication.
struct Branch {
    test: VariantBranch,
    unmatched: ir::Block,
    payload: Variable,
}

// Suspend emission at a nested call without recursing on the compiler
// stack. The enclosing body owns its bindings and uncommitted stores.
struct Expansion<'a> {
    parent: Option<Region>,
    lengths: BTreeMap<u32, Variable>,
    root_bindings: Vec<Root>,
    outgoing: Range<u32>,
    flow: Flow<'a>,
    destination: Destination,
    join: ir::Block,
    branch: Option<Branch>,
    order: Option<&'a [usize]>,
    defer_entry: bool,
    prefix: usize,
    block: usize,
    instruction: usize,
}

impl<'a> BodyLowering<'a> {
    pub(super) fn payload_store(&mut self, base: ir::Value, offset: i32, value: ir::Value) {
        self.store_payload_with_flags(base, offset, value, MemFlagsData::trusted());
    }

    // Defer the original alignment contract with the value. A wide
    // element's full-width lane can start at any byte in the tail.
    pub(super) fn store_payload_with_flags(
        &mut self,
        base: ir::Value,
        offset: i32,
        value: ir::Value,
        flags: MemFlagsData,
    ) {
        if let Some(region) = &mut self.region
            && matches!(region.failure, Failure::Replay(_))
        {
            region.writes.push((base, offset, value, flags));
        } else {
            self.builder.ins().store(flags, value, base, offset);
        }
    }

    // Each field and element lane uses a stable base and offset.
    // A live array has one fixed stride, so distinct elements never
    // partially overlap. Select raw bits in store order before extending
    // a packed value or testing vacancy.
    pub(super) fn payload_load(&mut self, ty: ir::Type, base: ir::Value, offset: i32) -> ir::Value {
        let value = self
            .builder
            .ins()
            .load(ty, MemFlagsData::trusted(), base, offset);
        self.forward_payload(value, base, offset)
    }

    pub(super) fn forward_payload(
        &mut self,
        mut value: ir::Value,
        base: ir::Value,
        offset: i32,
    ) -> ir::Value {
        let ty = self.builder.func.dfg.value_type(value);
        if let Some(region) = &self.region {
            for &(previous, at, bits, _) in &region.writes {
                if at == offset && self.builder.func.dfg.value_type(bits) == ty {
                    let same = self.builder.ins().icmp(IntCC::Equal, previous, base);
                    value = self.builder.ins().select(same, bits, value);
                }
            }
        }
        value
    }

    /// A region's private SSA state has no physical call frame. All nested
    /// guards recover at the outer site with its untouched inputs and PC.
    pub(super) fn miss_block(&mut self) -> ir::Block {
        if let Some(region) = &self.region {
            let Failure::Replay(miss) = region.failure else {
                unreachable!("a terminal region cannot miss")
            };
            return miss;
        }
        let miss = self.builder.create_block();
        self.builder.set_cold_block(miss);
        miss
    }

    pub(super) fn recover(
        &mut self,
        miss: ir::Block,
        fallback: impl FnOnce(&mut Self) -> Result<(), BackendCompileError>,
    ) -> Result<(), BackendCompileError> {
        if self.region.is_some() {
            return Ok(());
        }
        let join = self.builder.create_block();
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(miss);
        // Clear before reconstructing the original call or constructor
        // operands. A later effect must preserve every staged argument.
        self.prepare_outgoing()?;
        fallback(self)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }

    /// Publish only once, from the restored physical caller. A nested
    /// failure carries the innermost body but the outermost call PC.
    pub(super) fn expand_terminal(
        &mut self,
        site: &DirectCall,
        selections: &[DirectCall],
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let exit = self.builder.create_block();
        self.builder.set_cold_block(exit);
        self.builder.append_block_param(exit, types::I32);
        self.builder.append_block_param(exit, types::I64);
        let failure = Failure::Trap {
            exit,
            caller_pc: site.pc,
        };
        self.expand(site, failure, None, false, selections, cancel)?;
        let next = self.builder.create_block();
        self.builder.ins().jump(next, &[]);
        self.builder.switch_to_block(exit);
        let [status, origin] = *self
            .builder
            .block_params(exit)
            .first_chunk()
            .expect("expanded failure");
        self.terminal_failure(site.pc, status, origin)?;
        self.builder.switch_to_block(next);
        Ok(())
    }

    pub(super) fn expand(
        &mut self,
        site: &DirectCall,
        failure: Failure,
        path: Option<&'a Path>,
        defer_entry: bool,
        selections: &[DirectCall],
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        // A complete expansion cannot collect or reenter. Bind each
        // selected environment while its original receiver is live.
        // Cell contents remain mutable through every alias.
        let mut bound = Vec::with_capacity(selections.len());
        for selected in selections {
            bound.push((selected, self.captures(selected.captures)?));
        }
        let mut selections = bound.into_iter();
        let mut parents = Vec::new();
        let inputs = self.captures(site.captures)?;
        let mut current =
            self.enter_region((site, inputs), failure, path, defer_entry, None, cancel)?;
        loop {
            if let Some(child) = self.region_body(&mut current, failure, &mut selections, cancel)? {
                parents.push(current);
                current = self.enter_region(child, failure, path, false, None, cancel)?;
            } else {
                self.leave_region(current)?;
                let Some(parent) = parents.pop() else {
                    debug_assert_eq!(selections.len(), 0);
                    return Ok(());
                };
                current = parent;
            }
        }
    }

    // Keep the caller home intact until reservation succeeds. Its current
    // occupant may still be a factory input on the replay edge.
    pub(super) fn project_factory(
        &mut self,
        site: &DirectCall,
        words: usize,
        miss: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<Vec<ir::Value>, BackendCompileError> {
        let group = self.fields.len();
        self.fields.push(
            (0..words)
                .map(|_| self.builder.declare_var(types::I64))
                .collect(),
        );
        let failure = Failure::Replay(miss);
        let captures = self.captures(site.captures)?;
        let mut scope =
            self.enter_region((site, captures), failure, None, false, Some(group), cancel)?;
        if self
            .region_body(&mut scope, failure, &mut Vec::new().into_iter(), cancel)?
            .is_some()
        {
            return Err(internal_error("call inside projected factory"));
        }
        self.leave_region(scope)?;
        let vars = self.fields.pop().expect("factory fields");
        Ok(vars.iter().map(|&v| self.builder.use_var(v)).collect())
    }

    fn enter_region(
        &mut self,
        (site, captures): (&DirectCall, Captures),
        failure: Failure,
        path: Option<&'a Path>,
        defer_entry: bool,
        project: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<Expansion<'a>, BackendCompileError> {
        let body = self.bodies[site.target].as_ref().expect("qualified body");
        self.flow.check_group(site.result, body.group_result)?;
        let outgoing = root_window(body, self.pointer)?;
        let refs = outgoing.end as usize;
        let mut root_bindings = Vec::with_capacity(refs);
        let mut lengths = BTreeMap::new();
        let order = path.and_then(|p| p.blocks(site));
        let region = Region {
            writes: Vec::new(),
            failure,
            target: site.target,
            caller: match failure {
                Failure::Trap { .. } => self.position(site.pc).map(|(_, index)| index),
                Failure::Replay(_) => None,
            },
        };
        let mut flow = Flow::expanded(self, body, site, &captures.scalars, cancel)?;
        let sources = site.args.deferred_roots(&self.flow.body.ssa.operands);
        for index in 0..refs {
            let input = if let Some(&word) = captures.refs.get(index) {
                Some(word)
            } else if let Some(&src) = sources.get(index - captures.refs.len()) {
                // Expansion preserves an earlier proof for the exact input.
                // Captures and guarded projections still start at this call.
                if let Some(at) = self.flow.admission(src) {
                    flow.set_admission((body.param_count + index) as u32, Some(at));
                }
                if let Some(&value) = self.flow.enums.get(&src) {
                    flow.enums.insert((body.param_count + index) as u32, value);
                }
                let src = self.flow.root(src)?;
                if let Some(&Root::Fields(group)) = self.root_bindings.get(src as usize) {
                    root_bindings.push(Root::Fields(group));
                    continue;
                }
                let word = self.load_root_at(src)?;
                if let Some(&count) = self.array_lengths.get(&src) {
                    // Give each explicit parameter an independent length.
                    let length = self.builder.use_var(count);
                    let bound = self.builder.declare_var(types::I64);
                    self.builder.def_var(bound, length);
                    lengths.insert(index as u32, bound);
                }
                Some(word)
            } else {
                None
            };
            root_bindings.push(self.private_root(body, index, input));
        }
        let destination = match site.result {
            JitSlot::Empty => Destination::Unit,
            JitSlot::Group(ids, root) => Destination::Group(
                ids,
                root.map(|dst| (dst, self.builder.declare_var(self.pointer))),
            ),
            JitSlot::Scalar(dst) => {
                let (ty, var) = self.flow.value(dst)?;
                Destination::Scalar(ty, var)
            }
            JitSlot::Root(dst) => {
                if let Some(group) = project.or(self.field_group(dst)?) {
                    // The expansion returns one unique tail result. Bind it
                    // to the same variables through every forwarding layer.
                    let ScalarTerminator::Return {
                        value: JitSlot::Root(src),
                        ..
                    } = body.blocks[0].terminator
                    else {
                        return Err(internal_error("missing expanded object result"));
                    };
                    root_bindings[flow.root(src)? as usize] = Root::Fields(group);
                    Destination::Fields(project.is_none().then_some(dst), group)
                } else {
                    Destination::Root(dst, self.builder.declare_var(self.pointer))
                }
            }
        };
        let branch = if matches!(failure, Failure::Trap { .. })
            && let Destination::Root(dst, _) = destination
            && let Some(test) = self.operation_plan().summary.guards.variant_branch(site.pc)
            && !self.compilation.plans[site.target]
                .summary
                .returned_variants
                .is_empty()
        {
            let payload = self.builder.declare_var(types::I64);
            self.flow.bind_payload(dst, payload);
            Some(Branch {
                test,
                unmatched: self.builder.create_block(),
                payload,
            })
        } else {
            None
        };
        let expansion = Expansion {
            branch,
            parent: self.region.replace(region),
            lengths: mem::replace(&mut self.array_lengths, lengths),
            root_bindings: mem::replace(&mut self.root_bindings, root_bindings),
            outgoing: mem::replace(&mut self.outgoing_refs, outgoing),
            flow: mem::replace(&mut self.flow, flow),
            join: self.builder.create_block(),
            destination,
            order,
            defer_entry,
            prefix: 0,
            block: 0,
            instruction: 0,
        };
        self.entry()?;
        Ok(expansion)
    }

    fn leave_region(&mut self, scope: Expansion<'a>) -> Result<(), BackendCompileError> {
        self.region = scope.parent;
        self.array_lengths = scope.lengths;
        self.root_bindings = scope.root_bindings;
        self.outgoing_refs = scope.outgoing;
        self.flow = scope.flow;
        if let Some(branch) = scope.branch {
            // Both returns retire arguments and commit the canonical root.
            // The caller supplies the simultaneous edge arguments later.
            self.builder.switch_to_block(branch.unmatched);
            self.complete_exit(scope.destination)?;
            let next = self.builder.create_block();
            self.builder.ins().jump(next, &[]);
            self.flow.pending_branch = Some((branch.test.condition, next));
        }
        self.builder.switch_to_block(scope.join);
        self.complete_exit(scope.destination)
    }

    fn complete_exit(&mut self, destination: Destination) -> Result<(), BackendCompileError> {
        if let Destination::Root(dst, var) | Destination::Group(_, Some((dst, var))) = destination {
            let word = self.builder.use_var(var);
            self.store_root(dst, word)?;
        } else if let Destination::Fields(Some(dst), _) = destination {
            // The private reference fields are initialized on this edge
            // and the field-use proof excludes later reference stores.
            self.flow.set_admission(dst, self.builder.current_block());
        }
        self.retire_staged()
    }

    // Resume at the instruction after the child. Its successful join
    // already selected the physical block and bound the return value.
    fn region_body<'s>(
        &mut self,
        scope: &mut Expansion<'a>,
        failure: Failure,
        selections: &mut vec::IntoIter<(&'s DirectCall, Captures)>,
        cancel: &CancellationToken,
    ) -> Result<Option<(&'s DirectCall, Captures)>, BackendCompileError>
    where
        'a: 's,
    {
        let body = self.flow.body;
        for (index, successor) in block_order(body, scope.order).skip(scope.block) {
            let block = &body.blocks[index];
            if scope.instruction == 0 {
                self.flow
                    .enter(&mut self.builder, index, self.flow.blocks[index], cancel)?;
                if let Failure::Replay(miss) = failure
                    && block.terminator.traps()
                {
                    self.builder.ins().jump(miss, &[]);
                    scope.block += 1;
                    continue;
                }
            }
            for (position, op) in block
                .instructions
                .iter()
                .enumerate()
                .skip(scope.instruction)
            {
                let child = match op {
                    JitInstruction::Direct(child) => {
                        (child.as_ref(), self.captures(child.captures)?)
                    }
                    JitInstruction::Dispatch(_) | JitInstruction::Call(_) => {
                        let resolved = selections.next().expect("qualified callback");
                        debug_assert!(match op {
                            JitInstruction::Dispatch(group) =>
                                resolved.0.pc == group.call.pc as usize,
                            JitInstruction::Call(site) => resolved.0.pc == site.pc as usize,
                            _ => false,
                        });
                        resolved
                    }
                    _ => {
                        self.instruction(op, block.instructions[..position].last(), cancel)?;
                        continue;
                    }
                };
                scope.instruction = position + 1;
                return Ok(Some(child));
            }
            scope.block += 1;
            scope.instruction = 0;
            // All selected blocks have one incoming edge. Only a return
            // can commit their shared sequence of staged writes.
            if let Some(next) = successor {
                let target = self.edge(index, next)?;
                if let ScalarTerminator::Branch { condition, yes, no } = block.terminator {
                    debug_assert!(yes == next || no == next);
                    let cond = self.condition(condition)?;
                    let Failure::Replay(miss) = failure else {
                        return Err(internal_error("partial path in terminal expansion"));
                    };
                    let miss = Edge::plain(miss);
                    let (yes, no) = if yes == next {
                        (target, miss)
                    } else {
                        (miss, target)
                    };
                    Edge::branch(&mut self.builder, cond, &yes, &no);
                } else {
                    target.jump(&mut self.builder);
                }
                continue;
            }
            let region = self.region.as_mut().expect("active region");
            if scope.defer_entry && index == 0 {
                scope.prefix = region.writes.len();
            }
            if !scope.defer_entry || matches!(block.terminator, ScalarTerminator::Return { .. }) {
                for &(base, offset, bits, flags) in &region.writes {
                    self.builder.ins().store(flags, bits, base, offset);
                }
                // Only the entry dominates the other exits. Remove all
                // local writes before emitting another block.
                region.writes.truncate(scope.prefix);
            } else {
                debug_assert_eq!(region.writes.len(), scope.prefix);
            }
            if let ScalarTerminator::Return { value, .. } = block.terminator {
                let mut join = scope.join;
                match (scope.destination, value) {
                    (Destination::Unit, JitSlot::Empty) => {}
                    (Destination::Scalar(ty, var), JitSlot::Scalar(src)) => {
                        let value = self.read_as(src, ty)?;
                        self.builder.def_var(var, value);
                    }
                    (Destination::Group(dst, root), JitSlot::Group(src, payload)) => {
                        self.flow.check_group(value, self.flow.body.group_result)?;
                        // Both sites have been checked against the same callee signature.
                        if let Some(((_, var), id)) = root.zip(payload) {
                            let word = self.load_root(id)?;
                            self.builder.def_var(var, word);
                        }
                        for (&dst, &src) in dst.as_slice().iter().zip(src.as_slice()) {
                            let (ty, var) = scope.flow.value(dst)?;
                            let value = self.read_as(src, ty)?;
                            self.builder.def_var(var, value);
                        }
                    }
                    (Destination::Fields(_, group), JitSlot::Root(src))
                        if self.field_group(src)? == Some(group) => {}
                    (Destination::Root(_, var), JitSlot::Root(src)) => {
                        let value = self.load_root(src)?;
                        self.builder.def_var(var, value);
                        if let Some(branch) = &scope.branch {
                            let tag = self.operation_plan().summary.returned_variants[&src];
                            let bits = self.returned_bits(src, value);
                            self.builder.def_var(branch.payload, bits);
                            if tag != branch.test.tag {
                                join = branch.unmatched;
                            }
                        }
                    }
                    _ => return Err(internal_error("mismatched expanded return slot")),
                }
                self.builder.ins().jump(join, &[]);
            } else {
                self.terminator(index, &block.terminator, cancel)?;
            }
        }
        Ok(None)
    }

    // Only exact immediate constructors reach these edges. The tag, not
    // the bits, decides which arm can consume even a zero-valued payload.
    fn returned_bits(&mut self, src: u32, word: ir::Value) -> ir::Value {
        match self.flow.enums.get(&src).copied() {
            Some(EnumValue::Constructed {
                bits: Some(bits), ..
            }) => bits,
            Some(EnumValue::Constructed { bits: None, .. }) => {
                self.builder.ins().iconst(types::I64, 0)
            }
            // A dominating constructor may appear later in emission order.
            _ => self
                .builder
                .ins()
                .sshr_imm_u(word, i64::from(heap::PAYLOAD_SHIFT)),
        }
    }
}
