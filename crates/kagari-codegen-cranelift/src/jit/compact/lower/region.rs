//! Substitute bounded control flow before emitting any call protocol.
//! Every failure edge rejoins the original uncommitted call. Temporaries
//! are local SSA values and cannot span any safepoint.
use super::{
    BodyLowering,
    call::{capacity, inline_ends},
    scalar_type,
};
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_frontend::Variable;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{
        DirectCall, EnumOp, InlineBody, InstalledOp, JitBody, JitCapacity, JitInstruction,
        ScalarTerminator, Transfer,
    },
};
use std::mem;

pub(super) struct Region {
    pub(super) roots: Vec<Variable>,
    pub(super) staged: Vec<Variable>,
    pub(super) miss: ir::Block,
    // Compile-time only. Values and guards are emitted in program order.
    // Writes from one returning block are committed in order at its exit.
    writes: Vec<(ir::Value, i32, ir::Value)>,
}

const MAX_LEVELS: usize = 3;

struct Demand {
    depth: u32,
    banks: [u32; 2],
}

fn qualify(
    bodies: &[Option<JitBody>],
    site: &DirectCall,
    levels: usize,
    can_commit: bool,
    budget: &mut usize,
) -> Option<Demand> {
    if levels == 0
        || site.params.iter().copied().map(usize::from).sum::<usize>() != site.sources.len()
    {
        return None;
    }
    let body = bodies.get(site.target)?.as_ref()?;
    let mut demand = Demand {
        depth: 1,
        banks: site.ends,
    };
    let mut returns = false;
    for block in &body.blocks {
        *budget = budget.checked_sub(1)?;
        // IDs track discovery order. A forward diamond can jump to an
        // earlier ID. Only JumpBack carries a poll among these jumps.
        let returning = match block.terminator {
            ScalarTerminator::Branch { .. } => false,
            ScalarTerminator::Jump { poll, .. } if poll.is_none() || !EXECUTION_CANCELLATION => {
                false
            }
            ScalarTerminator::Return { .. } | ScalarTerminator::ReturnRef { .. } => {
                returns = true;
                can_commit
            }
            // No predecessor can commit. Leave the entire failing block,
            // including any effects before the trap, to the original call.
            ScalarTerminator::Trap { .. } => continue,
            _ => return None,
        };
        *budget = budget.checked_sub(block.instructions.len())?;
        // Float remainder and scalar hashing use pure leaves with no Runtime access.
        let mut writes = 0;
        for (index, op) in block.instructions.iter().enumerate() {
            let nested = match op {
                JitInstruction::Constant { .. }
                | JitInstruction::Copy { .. }
                | JitInstruction::CopyRoot { .. }
                | JitInstruction::Numeric { .. }
                | JitInstruction::StageBank { .. }
                | JitInstruction::Enum {
                    operation: EnumOp::Construct { .. },
                    ..
                } => continue,
                JitInstruction::Field {
                    transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                    ..
                } => {
                    // Pay for every potential alias tested by field_word.
                    *budget = budget.checked_sub(writes)?;
                    continue;
                }
                JitInstruction::Field {
                    transfer: Transfer::WriteRoot(_) | Transfer::WriteScalar(_),
                    ..
                }
                | JitInstruction::Array {
                    transfer: Transfer::WriteRoot(_) | Transfer::WriteScalar(_),
                    ..
                }
                | JitInstruction::Primitive {
                    kind: InstalledOp::Write(_),
                    ..
                } if returning => {
                    writes += 1;
                    continue;
                }
                // Only a field read can resolve aliases with staged writes.
                // Refuse other heap reads and managed calls after a write.
                _ if writes != 0 => return None,
                JitInstruction::Hash { .. }
                | JitInstruction::Primitive {
                    kind: InstalledOp::Sqrt(..) | InstalledOp::Scalar(..) | InstalledOp::ReadRoot(_),
                    ..
                }
                | JitInstruction::Enum {
                    operation: EnumOp::Direct { .. } | EnumOp::Scalar { .. } | EnumOp::Tag { .. },
                    ..
                }
                | JitInstruction::Array {
                    transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                    ..
                } => continue,
                JitInstruction::Direct(child) => {
                    // A child can commit only if every expanded ancestor
                    // returns immediately, with no staged writes of its own.
                    let terminal = returning && index + 1 == block.instructions.len();
                    qualify(bodies, child, levels - 1, terminal, budget)?
                }
                JitInstruction::Inline(child)
                    if !EXECUTION_CANCELLATION && usize::from(child.depth) < levels =>
                {
                    match &child.body {
                        InlineBody::Scalar { value, .. } => {
                            // The instruction itself already paid for one step.
                            let (steps, _) = value.computation()?;
                            *budget = budget.checked_sub(steps.len().saturating_sub(1))?;
                        }
                        InlineBody::Field {
                            transfer: Transfer::ReadScalar(_),
                            ..
                        } => {}
                        _ => return None,
                    }
                    Demand {
                        depth: child.depth.into(),
                        banks: inline_ends(child),
                    }
                }
                _ => return None,
            };
            demand.depth = demand.depth.max(nested.depth + 1);
            for (n, end) in demand.banks.iter_mut().enumerate() {
                *end = (*end).max(site.consumed[n].checked_add(nested.banks[n])?);
            }
        }
    }
    returns.then_some(demand)
}

impl BodyLowering<'_> {
    pub(super) fn payload_store(&mut self, base: ir::Value, offset: i32, value: ir::Value) {
        if let Some(region) = &mut self.region {
            region.writes.push((base, offset, value));
        } else {
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), value, base, offset);
        }
    }

    // Every field is an aligned word at a positive displacement. Array
    // stores use the full element address and zero displacement. Later
    // writes win even when two SSA parameters name the same object.
    pub(super) fn field_word(&mut self, base: ir::Value, offset: i32) -> ir::Value {
        let mut value = self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::trusted(), base, offset);
        if let Some(region) = &self.region {
            for &(previous, at, bits) in &region.writes {
                if at == offset {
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
            return region.miss;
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
        fallback(self)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }

    pub(super) fn try_region(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<bool, BackendCompileError> {
        if let Some(parent) = &self.region {
            self.expand(site, parent.miss, cancel)?;
            return Ok(true);
        }
        // The whole nested candidate spends the caller's remaining work.
        // A rejected site cannot consume the allowance of subsequent sites.
        let mut budget = self.region_budget;
        let Some(demand) = qualify(self.bodies, site, MAX_LEVELS, true, &mut budget) else {
            return Ok(false);
        };
        let Some(need) = JitCapacity::demand(demand.depth, 0, demand.banks) else {
            return Ok(false);
        };
        self.region_budget = budget;
        let miss = self.miss_block();
        let ready = capacity(&mut self.builder, self.calls.credit, need);
        self.require(ready, miss);
        self.expand(site, miss, cancel)?;
        self.recover(miss, |this| this.fallback_call(site, cancel))?;
        Ok(true)
    }

    fn expand(
        &mut self,
        site: &DirectCall,
        miss: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let body = self.bodies[site.target].as_ref().expect("qualified body");
        let roots = self.roots();
        let [refs, scalars] = site.extents.map(usize::from);
        let mut region = Region {
            roots: Vec::with_capacity(refs),
            staged: Vec::with_capacity(scalars),
            writes: Vec::new(),
            miss,
        };
        let (root_args, scalar_args) = site.sources.split_at(usize::from(site.params[0]));
        let (ref_prefix, scalar_prefix) = match site.captures {
            Some(inputs) => self.captures(roots, inputs)?,
            None => (Vec::new(), Vec::new()),
        };
        for index in 0..refs {
            let v = self.builder.declare_var(self.pointer);
            if let Some(&word) = ref_prefix.get(index) {
                self.builder.def_var(v, word);
            } else if let Some(&src) = root_args.get(index - ref_prefix.len()) {
                let word = self.load_root(roots, src)?;
                self.builder.def_var(v, word);
            }
            region.roots.push(v);
        }
        for _ in 0..scalars {
            region.staged.push(self.builder.declare_var(types::I64));
        }
        let mut slots = Vec::with_capacity(body.slots.len());
        for (index, &ty) in body.slots.iter().enumerate() {
            let var = self.builder.declare_var(scalar_type(ty)?);
            if let Some(&bits) = scalar_prefix.get(index) {
                let value = self.unpack_scalar(ty, bits)?;
                self.builder.def_var(var, value);
            } else if let Some(&src) = scalar_args.get(index - scalar_prefix.len()) {
                let value = self.read_as(src, ty)?;
                self.builder.def_var(var, value);
            }
            slots.push((ty, var));
        }
        let blocks = body
            .blocks
            .iter()
            .map(|_| self.builder.create_block())
            .collect();
        let parent = self.region.replace(region);
        let slots = mem::replace(&mut self.slots, slots);
        let blocks = mem::replace(&mut self.blocks, blocks);
        let bits = self.region_body(body, site, miss, cancel)?;
        self.region = parent;
        self.slots = slots;
        self.blocks = blocks;
        if let Some(dst) = site.result {
            self.write_bits(dst, bits)?;
        } else if let Some(dst) = site.root_result {
            self.store_root(roots, dst, bits)?;
        }
        self.clear_outgoing(roots, site.first_out, site.clear)
    }

    fn region_body(
        &mut self,
        body: &JitBody,
        site: &DirectCall,
        miss: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<ir::Value, BackendCompileError> {
        let join = self.builder.create_block();
        self.builder.append_block_param(join, types::I64);
        self.builder.ins().jump(self.blocks[0], &[]);
        for (index, block) in body.blocks.iter().enumerate() {
            self.builder.switch_to_block(self.blocks[index]);
            if matches!(block.terminator, ScalarTerminator::Trap { .. }) {
                self.builder.ins().jump(miss, &[]);
                continue;
            }
            for op in &block.instructions {
                self.instruction(op, cancel)?;
            }
            let value = match block.terminator {
                ScalarTerminator::Return {
                    value: Some(slot), ..
                } => self.read_bits(slot)?,
                ScalarTerminator::Return { value: None, .. } => {
                    self.builder.ins().iconst(types::I64, 0)
                }
                ScalarTerminator::ReturnRef { pc } => {
                    let src = site
                        .terminals
                        .iter()
                        .find(|(word, _)| *word as usize == pc)
                        .and_then(|(_, src)| *src)
                        .ok_or_else(|| internal_error("missing return slot"))?;
                    let roots = self.roots();
                    self.load_root(roots, src)?
                }
                _ => {
                    debug_assert!(self.region.as_ref().unwrap().writes.is_empty());
                    self.terminator(&block.terminator, cancel)?;
                    continue;
                }
            };
            let region = self.region.as_mut().expect("active region");
            for (base, offset, bits) in region.writes.drain(..) {
                self.builder
                    .ins()
                    .store(MemFlagsData::trusted(), bits, base, offset);
            }
            self.builder.ins().jump(join, &[value.into()]);
        }
        self.builder.switch_to_block(join);
        Ok(self.builder.block_params(join)[0])
    }
}
