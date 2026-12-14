//! Substitute bounded control flow before emitting any call protocol.
//! Every failure edge rejoins the original uncommitted call. Temporaries
//! are local SSA values and cannot span any safepoint.
use super::{BodyLowering, call::capacity, scalar_type};
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, types};
use cranelift_frontend::Variable;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{
    DirectCall, EnumOp, JitBody, JitCapacity, JitInstruction, ScalarTerminator, Transfer,
};
use std::mem;

pub(super) struct Region {
    pub(super) roots: Vec<Variable>,
    pub(super) staged: Vec<Variable>,
    pub(super) miss: ir::Block,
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
    for (i, block) in body.blocks.iter().enumerate() {
        *budget = budget.checked_sub(1 + block.instructions.len())?;
        match block.terminator {
            ScalarTerminator::Branch { yes, no, .. } if yes > i && no > i => {}
            ScalarTerminator::Jump { target, poll: None } if target > i => {}
            ScalarTerminator::Return { .. } | ScalarTerminator::ReturnRef { .. } => {}
            _ => return None,
        }
        // Float remainder and scalar hashing use pure leaves with no Runtime access.
        for (at, op) in block.instructions.iter().enumerate() {
            match op {
                JitInstruction::Constant { .. }
                | JitInstruction::Copy { .. }
                | JitInstruction::CopyRoot { .. }
                | JitInstruction::Numeric { .. }
                | JitInstruction::Hash { .. }
                | JitInstruction::StageBank { .. }
                | JitInstruction::Enum {
                    operation:
                        EnumOp::Construct { .. }
                        | EnumOp::Direct { .. }
                        | EnumOp::Scalar { .. }
                        | EnumOp::Tag { .. },
                    ..
                }
                | JitInstruction::Array {
                    transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                    ..
                }
                | JitInstruction::Field {
                    transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                    ..
                } => {}
                // Only the outermost callee may commit. No instruction
                // remaining after this point can miss, trap or collect.
                JitInstruction::Field {
                    transfer: Transfer::WriteScalar(_),
                    ..
                } if levels == MAX_LEVELS
                    && matches!(
                        block.terminator,
                        ScalarTerminator::Return { .. } | ScalarTerminator::ReturnRef { .. }
                    )
                    && (at + 1 == block.instructions.len()
                        || at + 2 == block.instructions.len()
                            && forwarded(op, &block.instructions[at + 1]).is_some()) => {}
                JitInstruction::Direct(child) => {
                    let nested = qualify(bodies, child, levels - 1, budget)?;
                    demand.depth = demand.depth.max(nested.depth + 1);
                    for (n, end) in demand.banks.iter_mut().enumerate() {
                        *end = (*end).max(site.consumed[n].checked_add(nested.banks[n])?);
                    }
                }
                _ => return None,
            }
        }
    }
    Some(demand)
}

/// An adjacent reload of exactly the same field observes the committed bits.
/// No identity, layout or operand can change between these instructions.
fn forwarded(store: &JitInstruction, load: &JitInstruction) -> Option<(u32, u32)> {
    if let JitInstruction::Field {
        receiver,
        layout,
        transfer: Transfer::WriteScalar(src),
        ..
    } = *store
        && let JitInstruction::Field {
            receiver: other,
            layout: read,
            transfer: Transfer::ReadScalar(dst),
            ..
        } = *load
        && receiver == other
        && layout == read
    {
        Some((src, dst))
    } else {
        None
    }
}

impl BodyLowering<'_> {
    pub(super) fn try_region(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<bool, BackendCompileError> {
        if let Some(parent) = &self.region {
            self.expand(site, parent.miss, cancel)?;
            return Ok(true);
        }
        let cap = self.region_budget.min(24);
        let mut budget = cap;
        let Some(demand) = qualify(self.bodies, site, MAX_LEVELS, &mut budget) else {
            return Ok(false);
        };
        let Some(need) = JitCapacity::demand(demand.depth, 0, demand.banks) else {
            return Ok(false);
        };
        self.region_budget -= cap - budget;
        let miss = self.builder.create_block();
        self.builder.set_cold_block(miss);
        let fast = self.builder.create_block();
        let join = self.builder.create_block();
        let (_, ready) = capacity(&mut self.builder, self.vmctx, need);
        self.builder.ins().brif(ready, fast, &[], miss, &[]);
        self.builder.switch_to_block(fast);
        self.expand(site, miss, cancel)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(miss);
        self.fallback_call(site, cancel)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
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
            miss,
        };
        let (root_args, scalar_args) = site.sources.split_at(usize::from(site.params[0]));
        let (ref_prefix, scalar_prefix) = match site.captures {
            Some(inputs) => self.captures(roots, inputs, miss)?,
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
        let bits = self.region_body(body, site, cancel)?;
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
        cancel: &CancellationToken,
    ) -> Result<ir::Value, BackendCompileError> {
        let join = self.builder.create_block();
        self.builder.append_block_param(join, types::I64);
        self.builder.ins().jump(self.blocks[0], &[]);
        for (index, block) in body.blocks.iter().enumerate() {
            self.builder.switch_to_block(self.blocks[index]);
            let mut previous = None;
            for op in &block.instructions {
                if let Some((src, dst)) = previous.and_then(|last| forwarded(last, op)) {
                    let bits = self.read_bits(src)?;
                    self.write_bits(dst, bits)?;
                } else {
                    self.instruction(op, cancel)?;
                }
                previous = Some(op);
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
                    self.terminator(&block.terminator, cancel)?;
                    continue;
                }
            };
            self.builder.ins().jump(join, &[value.into()]);
        }
        self.builder.switch_to_block(join);
        Ok(self.builder.block_params(join)[0])
    }
}
