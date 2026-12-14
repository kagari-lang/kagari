//! Substitute bounded control flow before emitting any call protocol.
//! Every failure edge rejoins the original uncommitted call. Temporaries
//! are local SSA values and cannot span any safepoint.
use super::{BodyLowering, call::capacity, scalar_type};
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_frontend::Variable;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{DirectCall, JitBody, ScalarTerminator};
use std::mem;

pub(super) struct Region {
    pub(super) roots: Vec<Variable>,
    pub(super) staged: Vec<Variable>,
    pub(super) miss: ir::Block,
    // Compile-time only. Values and guards are emitted in program order.
    // Writes from one returning block are committed in order at its exit.
    writes: Vec<(ir::Value, i32, ir::Value)>,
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

    pub(super) fn expand_call(
        &mut self,
        site: &DirectCall,
        need: u64,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let miss = self.miss_block();
        let ready = capacity(&mut self.builder, self.calls.credit, need);
        self.require(ready, miss);
        self.expand(site, miss, cancel)?;
        self.recover(miss, |this| this.fallback_call(site, cancel))
    }

    pub(super) fn expand(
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
