//! Substitute bounded control flow before emitting any call protocol.
//! Every failure edge rejoins the original uncommitted call. Temporaries
//! are local SSA values and cannot span any safepoint.
use super::{BodyLowering, scalar_type};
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
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{DirectArgs, DirectCall, JitBody, JitSlot, ScalarTerminator},
};
use std::{collections::BTreeMap, mem};

// Successful exits define the caller's typed variable directly. A root
// stays private until the caller's root window has been restored.
#[derive(Clone, Copy)]
enum Destination {
    Unit,
    Scalar(ValueType, Variable),
    Root(u32, Variable),
}

pub(super) struct Region<'a> {
    pub(super) miss: ir::Block,
    pub(super) path: Option<&'a Path>,
    // Compile-time only. Values and guards are emitted in program order.
    // Writes commit in order before a return or a proven infallible suffix.
    writes: Vec<(ir::Value, i32, ir::Value)>,
}

impl<'a> BodyLowering<'a> {
    pub(super) fn payload_store(&mut self, base: ir::Value, offset: i32, value: ir::Value) {
        if let Some(region) = &mut self.region {
            region.writes.push((base, offset, value));
        } else {
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), value, base, offset);
        }
    }

    // Fields use positive word offsets. Elements use their checked
    // address and offset zero. A live array has one fixed stride, so
    // distinct elements never partially overlap. Select raw bits in
    // store order before extending a packed value or testing vacancy.
    pub(super) fn payload_load(&mut self, ty: ir::Type, base: ir::Value, offset: i32) -> ir::Value {
        let mut value = self
            .builder
            .ins()
            .load(ty, MemFlagsData::trusted(), base, offset);
        if let Some(region) = &self.region {
            for &(previous, at, bits) in &region.writes {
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
        // Clear before reconstructing the original call or constructor
        // operands. A later effect must preserve every staged argument.
        self.prepare_outgoing()?;
        fallback(self)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }

    pub(super) fn expand(
        &mut self,
        site: &DirectCall,
        miss: ir::Block,
        path: Option<&'a Path>,
        defer_entry: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let body = self.bodies[site.target].as_ref().expect("qualified body");
        let [refs, scalars] = site.extents.map(usize::from);
        let outgoing = root_window(body, self.pointer)?;
        let mut root_vars = BTreeMap::new();
        let mut lengths = BTreeMap::new();
        let order = path.and_then(|p| p.blocks(site));
        let region = Region {
            path,
            writes: Vec::new(),
            miss,
        };
        let (root_args, scalar_args) = site.bank_sources().split_at(usize::from(site.params[0]));
        let mut snapshot = match site.args {
            DirectArgs::Snapshot(inputs) => self.arguments(inputs, site.params[1].into())?,
            DirectArgs::Banks(_) => 0..0,
        };
        let (ref_prefix, scalar_prefix) = match site.captures {
            Some(inputs) => self.captures(inputs)?,
            None => (Vec::new(), Vec::new()),
        };
        for index in 0..refs {
            let v = self.builder.declare_var(self.pointer);
            if let Some(&word) = ref_prefix.get(index) {
                self.builder.def_var(v, word);
            } else if let Some(&src) = root_args.get(index - ref_prefix.len()) {
                let word = self.load_root(src)?;
                self.builder.def_var(v, word);
                if let Some(&count) = self.array_lengths.get(&src) {
                    // Give each explicit parameter an independent length.
                    let length = self.builder.use_var(count);
                    let bound = self.builder.declare_var(types::I64);
                    self.builder.def_var(bound, length);
                    lengths.insert(index as u32, bound);
                }
            }
            root_vars.insert(index as u32, v);
        }
        let mut slots = Vec::with_capacity(scalars);
        for (index, &ty) in body.slots.iter().enumerate() {
            let var = self.builder.declare_var(scalar_type(ty)?);
            if let Some(&bits) = scalar_prefix.get(index) {
                let value = self.unpack_scalar(ty, bits)?;
                self.builder.def_var(var, value);
            } else if let Some(operand) = snapshot.next() {
                let (actual, value) = self.argument(operand)?;
                if actual != ty {
                    return Err(internal_error("mismatched expanded parameter type"));
                }
                self.builder.def_var(var, value);
            } else if let Some(&src) = scalar_args.get(index - scalar_prefix.len()) {
                let value = self.read_as(src, ty)?;
                self.builder.def_var(var, value);
            }
            slots.push((ty, var));
        }
        // Compact numbers outgoing words immediately after typed locals.
        // Only the suffix holds packed u64 carriers, regardless of source type.
        for _ in body.slots.len()..scalars {
            slots.push((ValueType::U64, self.builder.declare_var(types::I64)));
        }
        let blocks = body
            .blocks
            .iter()
            .map(|_| self.builder.create_block())
            .collect();
        let destination = match site.result {
            JitSlot::Empty => Destination::Unit,
            JitSlot::Scalar(dst) => {
                let (ty, var) = self.slot(dst)?;
                Destination::Scalar(ty, var)
            }
            JitSlot::Root(dst) => Destination::Root(dst, self.builder.declare_var(self.pointer)),
        };
        let parent = self.region.replace(region);
        let lengths = mem::replace(&mut self.array_lengths, lengths);
        let root_vars = mem::replace(&mut self.root_vars, root_vars);
        let outgoing = mem::replace(&mut self.outgoing_refs, outgoing);
        let slots = mem::replace(&mut self.slots, slots);
        let arguments = mem::replace(&mut self.arguments, body.arguments.as_deref());
        let blocks = mem::replace(&mut self.blocks, blocks);
        self.region_body(body, miss, order, destination, defer_entry, cancel)?;
        self.region = parent;
        self.array_lengths = lengths;
        self.root_vars = root_vars;
        self.outgoing_refs = outgoing;
        self.slots = slots;
        self.arguments = arguments;
        self.blocks = blocks;
        if let Destination::Root(dst, var) = destination {
            let word = self.builder.use_var(var);
            self.store_root(dst, word)?;
        }
        self.retire_staged()
    }

    fn region_body(
        &mut self,
        body: &JitBody,
        miss: ir::Block,
        order: Option<&[usize]>,
        destination: Destination,
        defer_entry: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let join = self.builder.create_block();
        let mut prefix = 0;
        self.builder.ins().jump(self.blocks[0], &[]);
        for (index, successor) in block_order(body, order) {
            let block = &body.blocks[index];
            self.builder.switch_to_block(self.blocks[index]);
            if matches!(block.terminator, ScalarTerminator::Trap { .. }) {
                self.builder.ins().jump(miss, &[]);
                continue;
            }
            for op in &block.instructions {
                self.instruction(op, &Default::default(), cancel)?;
            }
            // All selected blocks have one incoming edge. Only a return
            // can commit their shared sequence of staged writes.
            if let Some(next) = successor {
                let target = self.blocks[next];
                if let ScalarTerminator::Branch { condition, yes, no } = block.terminator {
                    debug_assert!(yes == next || no == next);
                    let cond = self.condition(condition)?;
                    let (yes, no) = if yes == next {
                        (target, miss)
                    } else {
                        (miss, target)
                    };
                    self.builder.ins().brif(cond, yes, &[], no, &[]);
                } else {
                    self.builder.ins().jump(target, &[]);
                }
                continue;
            }
            let region = self.region.as_mut().expect("active region");
            if defer_entry && index == 0 {
                prefix = region.writes.len();
            }
            if !defer_entry || matches!(block.terminator, ScalarTerminator::Return { .. }) {
                for &(base, offset, bits) in &region.writes {
                    self.builder
                        .ins()
                        .store(MemFlagsData::trusted(), bits, base, offset);
                }
                // Only the entry dominates the other exits. Remove all
                // local writes before emitting another block.
                region.writes.truncate(prefix);
            } else {
                debug_assert_eq!(region.writes.len(), prefix);
            }
            if let ScalarTerminator::Return { value, .. } = block.terminator {
                match (destination, value) {
                    (Destination::Unit, JitSlot::Empty) => {}
                    (Destination::Scalar(ty, var), JitSlot::Scalar(src)) => {
                        let value = self.read_as(src, ty)?;
                        self.builder.def_var(var, value);
                    }
                    (Destination::Root(_, var), JitSlot::Root(src)) => {
                        let value = self.load_root(src)?;
                        self.builder.def_var(var, value);
                    }
                    _ => return Err(internal_error("mismatched expanded return slot")),
                }
                self.builder.ins().jump(join, &[]);
            } else {
                self.terminator(&block.terminator, cancel)?;
            }
        }
        self.builder.switch_to_block(join);
        Ok(())
    }
}
