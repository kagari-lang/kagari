//! Substitute bounded control flow before emitting any call protocol.
//! Speculative misses rejoin the uncommitted call. Complete regions
//! commit in order and retain the exact source of a terminal failure.
use super::{
    BodyLowering, Root,
    flow::{Edge, Flow},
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
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{DirectCall, JitBody, JitSlot, ScalarTerminator},
};
use std::{collections::BTreeMap, mem};

// Successful exits define the caller's typed variable directly. A root
// stays private until the caller's root window has been restored.
#[derive(Clone, Copy)]
enum Destination {
    Unit,
    Scalar(ValueType, Variable),
    Root(u32, Variable),
    Fields(usize),
}

#[derive(Clone, Copy)]
pub(super) enum Failure {
    Replay(ir::Block),
    Trap { exit: ir::Block, caller_pc: usize },
}

pub(super) struct Region<'a> {
    pub(super) failure: Failure,
    pub(super) target: usize,
    pub(super) caller: Option<u32>,
    pub(super) path: Option<&'a Path>,
    // Compile-time only. Values and guards are emitted in program order.
    // Writes commit in order before a return or a proven infallible suffix.
    writes: Vec<(ir::Value, i32, ir::Value)>,
}

impl<'a> BodyLowering<'a> {
    pub(super) fn payload_store(&mut self, base: ir::Value, offset: i32, value: ir::Value) {
        if let Some(region) = &mut self.region
            && matches!(region.failure, Failure::Replay(_))
        {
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
        self.expand(site, failure, None, false, cancel)?;
        let next = self.builder.create_block();
        self.builder.ins().jump(next, &[]);
        self.builder.switch_to_block(exit);
        self.publish_roots(site.pc)?;
        self.prepare_outgoing()?;
        let [status, origin] = *self
            .builder
            .block_params(exit)
            .first_chunk()
            .expect("expanded failure");
        self.expose_frame();
        self.return_failure(status, origin);
        self.builder.switch_to_block(next);
        Ok(())
    }

    pub(super) fn expand(
        &mut self,
        site: &DirectCall,
        failure: Failure,
        path: Option<&'a Path>,
        defer_entry: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let body = self.bodies[site.target].as_ref().expect("qualified body");
        let refs = usize::from(site.extents[0]);
        let outgoing = root_window(body, self.pointer)?;
        let mut root_bindings = Vec::with_capacity(refs);
        let mut lengths = BTreeMap::new();
        let order = path.and_then(|p| p.blocks(site));
        let region = Region {
            path,
            writes: Vec::new(),
            failure,
            target: site.target,
            caller: match failure {
                Failure::Trap { .. } => self.position(site.pc).map(|(_, index)| index),
                Failure::Replay(_) => None,
            },
        };
        let (ref_prefix, scalar_prefix) = match site.captures {
            Some(inputs) => self.captures(inputs)?,
            None => (Vec::new(), Vec::new()),
        };
        let mut flow = Flow::new(&mut self.builder, body, cancel)?;
        let sources = site.args.deferred_roots(&self.flow.body.ssa.operands);
        for index in 0..refs {
            let input = if let Some(&word) = ref_prefix.get(index) {
                Some(word)
            } else if let Some(&src) = sources.get(index - ref_prefix.len()) {
                // Expansion preserves an earlier proof for the exact input.
                // Captures and guarded projections still start at this call.
                if let Some(at) = self.flow.admission(src) {
                    flow.set_admission((body.param_count + index) as u32, Some(at));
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
        self.bind_scalars(site, body, &scalar_prefix, |builder, index, value| {
            let (_, var) = flow.value(index)?;
            builder.def_var(var, value);
            Ok(())
        })?;
        let destination = match site.result {
            JitSlot::Empty => Destination::Unit,
            JitSlot::Scalar(dst) => {
                let (ty, var) = self.flow.value(dst)?;
                Destination::Scalar(ty, var)
            }
            JitSlot::Root(dst) => {
                if let Some(group) = self.field_group(dst)? {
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
                    Destination::Fields(group)
                } else {
                    Destination::Root(dst, self.builder.declare_var(self.pointer))
                }
            }
        };
        let parent = self.region.replace(region);
        let lengths = mem::replace(&mut self.array_lengths, lengths);
        let root_bindings = mem::replace(&mut self.root_bindings, root_bindings);
        let outgoing = mem::replace(&mut self.outgoing_refs, outgoing);
        let flow = mem::replace(&mut self.flow, flow);
        self.region_body(body, failure, order, destination, defer_entry, cancel)?;
        self.region = parent;
        self.array_lengths = lengths;
        self.root_bindings = root_bindings;
        self.outgoing_refs = outgoing;
        self.flow = flow;
        if let Destination::Root(dst, var) = destination {
            let word = self.builder.use_var(var);
            self.store_root(dst, word)?;
        } else if let Destination::Fields(_) = destination
            && let JitSlot::Root(dst) = site.result
        {
            // The private reference fields are initialized on this edge
            // and the field-use proof excludes later reference stores.
            self.flow.set_admission(dst, self.builder.current_block());
        }
        self.retire_staged()
    }

    fn region_body(
        &mut self,
        body: &JitBody,
        failure: Failure,
        order: Option<&[usize]>,
        destination: Destination,
        defer_entry: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let join = self.builder.create_block();
        let mut prefix = 0;
        self.entry()?;
        for (index, successor) in block_order(body, order) {
            let block = &body.blocks[index];
            self.flow
                .enter(&mut self.builder, index, self.flow.blocks[index], cancel)?;
            if let Failure::Replay(miss) = failure
                && block.terminator.traps()
            {
                self.builder.ins().jump(miss, &[]);
                continue;
            }
            for op in &block.instructions {
                self.instruction(op, cancel)?;
            }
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
                    (Destination::Fields(group), JitSlot::Root(src))
                        if self.field_group(src)? == Some(group) => {}
                    (Destination::Root(_, var), JitSlot::Root(src)) => {
                        let value = self.load_root(src)?;
                        self.builder.def_var(var, value);
                    }
                    _ => return Err(internal_error("mismatched expanded return slot")),
                }
                self.builder.ins().jump(join, &[]);
            } else {
                self.terminator(index, &block.terminator, cancel)?;
            }
        }
        self.builder.switch_to_block(join);
        Ok(())
    }
}
