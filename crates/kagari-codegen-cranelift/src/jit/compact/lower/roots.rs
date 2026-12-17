//! Synchronize local SSA references with the shadow bank at transfers.
//! Physical outgoing roots for a single native frame. Slots below the
//! staged end are initialized, including holes. Slots above it are null
//! on standalone public paths. A core may leave stale words there
//! until publication. Uninitialized words require a pending private frame.
//! No machine state is needed to track this boundary.
mod placement;

use super::{BodyLowering, Ingress, check_cancel};
use crate::{
    internal_error,
    jit::compact::{
        abi::Entry,
        banks::{bank_word, clear_words},
    },
};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData};
use cranelift_frontend::Variable;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    jit::{EnumOp, JitBanks, JitBody, JitInstruction, ScalarTerminator},
    roots::Point,
};
use std::mem::offset_of;

#[derive(Clone, Copy)]
pub(super) enum Root {
    Bank,
    Local(Variable),
    Input(ir::Value),
    Capture(ir::Value),
    /// Index into this machine function's field variables. No root word exists.
    Fields(usize),
}

impl BodyLowering<'_> {
    // A private invocation cannot resume after a collecting transfer.
    // Keep the caller's SSA definition through arbitrary joins and loops
    // unless an operation can replace this particular home.
    pub(super) fn private_root(
        &mut self,
        body: &JitBody,
        slot: usize,
        input: Option<ir::Value>,
    ) -> Root {
        if let Some(value) = input
            && let Some(facts) = &body.ssa.local_roots
            && facts.usage[slot].writes == 0
        {
            return Root::Input(value);
        }
        let var = self.builder.declare_var(self.pointer);
        if let Some(value) = input {
            self.builder.def_var(var, value);
        }
        Root::Local(var)
    }

    fn physical_roots(&mut self) -> ir::Value {
        self.header_word(self.runtime, offset_of!(JitBanks, roots))
    }

    pub(super) fn roots(&mut self) -> ir::Value {
        debug_assert!(self.region.is_none());
        if self.pending.is_none() && !self.flow.body.banked() {
            return self.physical_roots();
        }
        let base = self
            .builder
            .use_var(self.root_base.expect("physical frame"));
        if self.flow.body.banked() {
            return base;
        }
        // A scalar-only frame needs storage only for an admitted child
        // or a managed operation. Its public adapter cannot borrow it.
        let published = self.physical_roots();
        let pending = self.pending_depth();
        self.builder.ins().select(pending, base, published)
    }

    pub(super) fn pending_depth(&mut self) -> ir::Value {
        match self.pending {
            Some(depth) => self.builder.use_var(depth),
            None => self.builder.ins().iconst(self.pointer, 0),
        }
    }

    pub(super) fn reset_depth(&mut self) {
        if let Some(depth) = self.pending {
            let zero = self.builder.ins().iconst(self.pointer, 0);
            self.builder.def_var(depth, zero);
        }
    }

    // A banked body always has an admitted prefix. A scalar public
    // entry can have opaque callback state, so it can only project
    // a pending frame admitted by its private caller.
    fn with_frame_banks(&mut self, emit: impl FnOnce(&mut Self, ir::Value)) {
        let Some(depth) = self.pending else { return };
        let pending = self.builder.use_var(depth);
        if self.flow.body.banked() {
            emit(self, pending);
            return;
        }
        let expose = self.builder.create_block();
        let next = self.builder.create_block();
        if self
            .builder
            .current_block()
            .is_some_and(|b| self.builder.func.layout.is_cold(b))
        {
            self.builder.set_cold_block(expose);
            self.builder.set_cold_block(next);
        }
        self.builder.ins().brif(pending, expose, &[], next, &[]);
        self.builder.switch_to_block(expose);
        emit(self, pending);
        self.builder.ins().jump(next, &[]);
        self.builder.switch_to_block(next);
    }

    fn set_frame(&mut self, pending: ir::Value, roots: ir::Value) {
        let flags = MemFlagsData::trusted();
        self.builder.ins().store(
            flags,
            pending,
            self.runtime,
            offset_of!(JitBanks, pending) as i32,
        );
        self.builder.ins().store(
            flags,
            roots,
            self.runtime,
            offset_of!(JitBanks, roots) as i32,
        );
    }

    fn store_frame(&mut self, pending: ir::Value) {
        let roots = self.builder.use_var(self.root_base.expect("framed entry"));
        self.set_frame(pending, roots);
    }

    pub(super) fn expose_frame(&mut self) {
        self.with_frame_banks(Self::store_frame);
    }

    // Cancellation consumes the chain. A successful poll leaves both
    // the published prefix and the private continuation unchanged.
    pub(super) fn expose_poll(&mut self) -> Variable {
        let saved = self.builder.declare_var(self.pointer);
        let zero = self.builder.ins().iconst(self.pointer, 0);
        self.builder.def_var(saved, zero);
        self.with_frame_banks(|this, pending| {
            let published = this.physical_roots();
            this.builder.def_var(saved, published);
            this.store_frame(pending);
        });
        saved
    }

    pub(super) fn restore_poll(&mut self, saved: Variable) {
        self.with_frame_banks(|this, _| {
            let roots = this.builder.use_var(saved);
            let zero = this.builder.ins().iconst(this.pointer, 0);
            this.set_frame(zero, roots);
        });
    }

    pub(super) fn field_group(&self, id: u32) -> Result<Option<usize>, BackendCompileError> {
        let home = self.flow.root(id)?;
        Ok(match self.root_bindings.get(home as usize) {
            Some(&Root::Fields(group)) => Some(group),
            _ => None,
        })
    }

    // Locally promoted constructors define these variables at allocation.
    // A predicate instead receives the same raw words at private ingress.
    fn field_root(&mut self, words: usize, input: Option<(ir::Block, usize, usize)>) -> Root {
        let vars = (0..words)
            .map(|i| {
                let var = self.builder.declare_var(self.pointer);
                if let Some((block, root, tail)) = input {
                    let index = if i == 0 { 1 + root } else { tail + i };
                    let value = self.builder.block_params(block)[index];
                    self.builder.def_var(var, value);
                }
                var
            })
            .collect();
        let group = self.fields.len();
        self.fields.push(vars);
        Root::Fields(group)
    }

    pub(super) fn enter_roots(
        &mut self,
        body: &JitBody,
        ingress: &Ingress,
    ) -> Result<(), BackendCompileError> {
        self.root_bindings.reserve(body.refs.len());
        let costs = if self.root_base.is_some() {
            placement::costs(self, body)?
        } else {
            Vec::new()
        };
        if self.root_base.is_some() {
            self.sync_masks.resize(body.refs.len().div_ceil(64), 0);
        }
        let mut tail = body.ref_count;
        for slot in 0..body.refs.len() {
            check_cancel(self.cancel)?;
            let binding = if let Entry::Fields(groups) = &self.plan.entry
                && let Some(&words) = groups.get(&slot)
            {
                let Ingress::Core { block, .. } = *ingress else {
                    return Err(internal_error("missing private field ingress"));
                };
                let binding = self.field_root(words, Some((block, slot, tail)));
                tail += words - 1;
                binding
            } else if let Some(&words) = self.plan.fields.get(&(slot as u16)) {
                self.field_root(words, None)
            } else if self.root_base.is_none() {
                let Ingress::Core {
                    block,
                    receiver,
                    environment,
                } = *ingress
                else {
                    return Err(internal_error("missing private ingress"));
                };
                let params = self.builder.block_params(block);
                let input = if slot >= body.ref_count {
                    None
                } else if let Some(env) = environment {
                    Some(if slot < env.refs {
                        let base = params[1];
                        if body
                            .ssa
                            .local_roots
                            .as_ref()
                            .is_some_and(|facts| facts.usage[slot].writes == 0)
                        {
                            self.root_bindings.push(Root::Capture(base));
                            continue;
                        }
                        bank_word(&mut self.builder, base, slot as u32)?
                    } else {
                        params[3 + slot - env.refs]
                    })
                } else {
                    Some(params[1 + usize::from(receiver) + slot])
                };
                self.private_root(body, slot, input)
            } else if body.ssa.local_roots.as_ref().is_some_and(|facts| {
                // Estimate synchronization versus storage in bank words.
                let usage = facts.usage[slot];
                costs[slot]
                    <= usage.reads as usize
                        + usage.writes as usize
                        + usize::from(slot < body.ref_count)
            }) {
                self.sync_masks[slot / 64] |= 1 << (slot % 64);
                Root::Local(self.builder.declare_var(self.pointer))
            } else {
                Root::Bank
            };
            self.root_bindings.push(binding);
        }
        if self.root_base.is_none() {
            return Ok(());
        }
        if self.pending.is_none() && body.banked() {
            self.renew_base();
        }
        self.reload_roots(Point::before(0))
    }

    // All reaching definitions share a placement. Without a liveness
    // map the whole initialized bank stays authoritative.
    fn live_roots(
        &mut self,
        point: Point,
        mut visit: impl FnMut(&mut Self, u32, Variable, bool) -> Result<(), BackendCompileError>,
    ) -> Result<(), BackendCompileError> {
        if let Some(facts) = &self.flow.body.ssa.local_roots {
            for (lane, mut live) in facts.map.masks(point).enumerate() {
                check_cancel(self.cancel)?;
                live &= self.sync_masks[lane];
                while live != 0 {
                    let slot = lane * 64 + live.trailing_zeros() as usize;
                    live &= live - 1;
                    let Root::Local(var) = self.root_bindings[slot] else {
                        return Err(internal_error("missing synchronized SSA local"));
                    };
                    visit(self, slot as u32, var, facts.usage[slot].writes != 0)?;
                }
            }
        }
        Ok(())
    }

    // Only the result escapes a return. Its definition may be at the
    // return PC itself, after the last pre-instruction GC snapshot.
    pub(super) fn publish_result(&mut self, home: u32) -> Result<(), BackendCompileError> {
        let slot = home as usize;
        if self.root_base.is_some()
            && let Root::Local(var) = self.root_bindings[slot]
            && self
                .flow
                .body
                .ssa
                .local_roots
                .as_ref()
                .is_none_or(|facts| facts.usage[slot].writes != 0)
        {
            let base = self.roots();
            let value = self.builder.use_var(var);
            self.store_word(base, home, value)?;
        }
        Ok(())
    }

    pub(super) fn publish_roots(&mut self, pc: usize) -> Result<(), BackendCompileError> {
        if self.root_base.is_none() || self.root_bindings.is_empty() {
            return Ok(());
        }
        let base = self.roots();
        self.live_roots(Point::before(pc as u32), |this, slot, var, written| {
            if !written {
                return Ok(());
            }
            let value = this.builder.use_var(var);
            this.store_word(base, slot, value)
        })
    }

    pub(super) fn refresh_roots(&mut self, pc: usize) -> Result<(), BackendCompileError> {
        self.reset_depth();
        if self.flow.body.banked() {
            self.renew_base();
        }
        self.reload_roots(Point::after(pc as u32))
    }

    fn renew_base(&mut self) {
        let base = self.physical_roots();
        self.builder
            .def_var(self.root_base.expect("physical frame"), base);
    }

    fn reload_roots(&mut self, point: Point) -> Result<(), BackendCompileError> {
        debug_assert!(self.region.is_none());
        if self.root_bindings.is_empty() {
            return Ok(());
        }
        let base = self.roots();
        self.live_roots(point, |this, slot, var, _| {
            let value = bank_word(&mut this.builder, base, slot)?;
            this.builder.def_var(var, value);
            Ok(())
        })
    }

    pub(super) fn staged_limit(&self, count: u32) -> Result<u32, BackendCompileError> {
        self.outgoing_refs
            .start
            .checked_add(count)
            .filter(|&n| n <= self.outgoing_refs.end)
            .ok_or_else(|| internal_error("invalid staged root extent"))
    }

    // Normalize all incoming paths to a join, including predecessors
    // that staged nothing. A larger prefix on another edge adds only
    // nulls. The verifier's may-write union survives loss of exact types.
    pub(super) fn successor_limit(
        &self,
        body: &JitBody,
        end: &ScalarTerminator,
        cancel: &CancellationToken,
    ) -> Result<u32, BackendCompileError> {
        if !self.private_outgoing {
            return Ok(self.outgoing_refs.start);
        }
        let mut count = 0;
        for (edge, target) in end.successors().enumerate() {
            if edge != 0 && matches!(end, ScalarTerminator::Switch { .. }) {
                check_cancel(cancel)?;
            }
            let block = body
                .blocks
                .get(target)
                .ok_or_else(|| internal_error("unknown staged root successor"))?;
            count = count.max(block.staged_entry);
        }
        self.staged_limit(count)
    }

    pub(super) fn stage_root(&mut self, dst: u32) -> Result<(), BackendCompileError> {
        if !self.outgoing_refs.contains(&dst) {
            return Err(internal_error("invalid outgoing root destination"));
        }
        if self.region.is_some() {
            return Ok(());
        }
        self.initialize_to(dst)?;
        self.staged_end = self.staged_end.max(dst + 1);
        Ok(())
    }

    // Record consumption only after both the hit and miss have been
    // lowered from the same pre-operation state. An opaque effect may
    // preserve partial arguments. Its callback initialized the full bank.
    pub(super) fn consumed(&mut self, op: &JitInstruction) {
        if self.region.is_none()
            && matches!(
                op,
                JitInstruction::Call(_)
                    | JitInstruction::Direct(_)
                    | JitInstruction::Dispatch(_)
                    | JitInstruction::Inline(_)
                    | JitInstruction::Allocate(_)
                    | JitInstruction::Construct(_)
                    | JitInstruction::Concat { .. }
                    | JitInstruction::Primitive { .. }
                    | JitInstruction::Enum {
                        operation: EnumOp::Construct { .. },
                        ..
                    }
            )
        {
            self.staged_end = self.outgoing_refs.start;
        }
    }

    pub(super) fn initialize_to(&mut self, end: u32) -> Result<(), BackendCompileError> {
        if self.private_outgoing && self.staged_end < end {
            let roots = self.roots();
            clear_words(&mut self.builder, roots, self.staged_end..end)?;
        }
        Ok(())
    }

    // Initialize before reconstructing operands on a miss. Clearing at
    // the callback itself could discard a just-restored argument.
    pub(super) fn prepare_outgoing(&mut self) -> Result<(), BackendCompileError> {
        self.initialize_to(self.outgoing_refs.end)
    }

    // No child borrowed the suffix. Only the caller's staged prefix
    // can hold roots to retire, even after an actual scalar call.
    pub(super) fn retire_staged(&mut self) -> Result<(), BackendCompileError> {
        if self.region.is_none() && self.staged_end > self.outgoing_refs.start {
            let roots = self.roots();
            clear_words(
                &mut self.builder,
                roots,
                self.outgoing_refs.start..self.staged_end,
            )?;
        }
        Ok(())
    }

    // A child can borrow the entire suffix through its descendants.
    // Restore the public entry invariant even when no argument was staged.
    pub(super) fn clear_outgoing(&mut self) -> Result<(), BackendCompileError> {
        if !self.outgoing_refs.is_empty() {
            let roots = self.roots();
            clear_words(&mut self.builder, roots, self.outgoing_refs.clone())?;
        }
        Ok(())
    }
}
