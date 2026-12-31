//! A framed core owns a fixed stack window. Public entries use Runtime
//! banks and spill suspended callers to a separate reusable stack slot.
mod placement;

use super::{BodyLowering, Ingress, call::stack_words, check_cancel};
use crate::{
    internal_error,
    jit::compact::banks::{bank_word, clear_words, needs_clear_loop, offset},
};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types},
};
use cranelift_frontend::Variable;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    jit::{JitBanks, JitBody, JitVmCtx, ScalarTerminator, ScalarWindow},
    roots::Point,
};
use std::{collections::BTreeMap, mem::offset_of};

#[derive(Default)]
pub(super) struct Frame {
    roots: Option<ir::StackSlot>,
    groups: BTreeMap<u32, u32>,
    pub(super) scalars: Option<ir::StackSlot>,
    pub(super) inputs: [ScalarWindow; 2],
}

pub(super) struct Suspended {
    saved_epoch: Option<ir::Value>,
    homes: Vec<u32>,
    roots: Vec<(ir::StackSlot, u32)>,
}

#[derive(Clone, Copy)]
pub(super) enum Root {
    Bank,
    Local(Variable),
    Input(ir::Value),
    Capture(ir::Value),
}

impl BodyLowering<'_> {
    // Only a noncollecting leaf can retain immutable input pointers.
    fn leaf_root(&mut self, body: &JitBody, slot: usize, input: Option<ir::Value>) -> Root {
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

    pub(super) fn roots(&mut self) -> ir::Value {
        self.builder
            .use_var(self.root_base.expect("physical frame"))
    }

    pub(super) fn expose_frame(&mut self) {
        if self.out.is_some() {
            return;
        }
        let roots = if self.frame.roots.is_some() {
            self.roots()
        } else {
            self.builder.ins().iconst(self.pointer, 0)
        };
        let scalars = self.expose_scalars();
        for (field, value) in [
            (offset_of!(JitVmCtx, frame_roots), roots),
            (offset_of!(JitVmCtx, frame_scalars), scalars),
        ] {
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), value, self.vmctx, field as i32);
        }
    }

    pub(super) fn enter_roots(
        &mut self,
        body: &JitBody,
        ingress: &Ingress,
    ) -> Result<(), BackendCompileError> {
        self.root_bindings.reserve(body.refs.len());
        let first = 1 + usize::from(self.group_out.is_some());
        if let Some(var) = self.root_base {
            placement::prepare(self, body)?;
            if let Ingress::Core {
                block,
                receiver,
                environment,
            } = *ingress
            {
                if environment.is_some() {
                    return Err(internal_error("borrowed environment in a framed core"));
                }
                if body.banked() {
                    let slot = stack_words(&mut self.builder, self.outgoing_refs.end as usize);
                    self.frame.roots = Some(slot);
                    let base = self.builder.ins().stack_addr(self.pointer, slot, 0);
                    self.builder.def_var(var, base);
                    let start = first + usize::from(receiver);
                    for i in 0..body.ref_count {
                        check_cancel(self.cancel)?;
                        let value = self.builder.block_params(block)[start + i];
                        self.store_word(base, i as u32, value)?;
                    }
                    // A backedge can contribute a staged prefix to block zero.
                    // Every other outgoing word is initialized at its use.
                    let end = self.staged_limit(body.blocks[0].staged_entry)?;
                    clear_words(&mut self.builder, base, body.ref_count as u32..end)?;
                }
            } else {
                self.renew_base();
            }
        }
        for slot in 0..body.refs.len() {
            check_cancel(self.cancel)?;
            let binding = if self.root_base.is_none() {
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
                        let base = params[first];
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
                        params[first + 2 + slot - env.refs]
                    })
                } else {
                    Some(params[first + usize::from(receiver) + slot])
                };
                self.leaf_root(body, slot, input)
            } else if self
                .sync_masks
                .get(slot / 64)
                .is_some_and(|mask| mask & (1 << (slot % 64)) != 0)
            {
                Root::Local(self.builder.declare_var(self.pointer))
            } else {
                Root::Bank
            };
            self.root_bindings.push(binding);
        }
        if !body.ssa.working.roots.is_empty() {
            self.root_bindings
                .resize(body.refs.len() + body.outgoing_refs, Root::Bank);
            for _ in &body.ssa.working.roots {
                self.root_bindings
                    .push(Root::Local(self.builder.declare_var(self.pointer)));
            }
        }
        if self.root_base.is_none() {
            return Ok(());
        }

        if let Ingress::Core {
            block, receiver, ..
        } = *ingress
        {
            let start = first + usize::from(receiver);
            return self.live_roots(Point::before(0), |this, home, var, _| {
                let value = if (home as usize) < body.ref_count {
                    this.builder.block_params(block)[start + home as usize]
                } else {
                    this.builder.ins().iconst(this.pointer, 0)
                };
                this.builder.def_var(var, value);
                Ok(())
            });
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
        if self.out.is_some()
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
        if self.root_base.is_none() || self.flow.body.refs.is_empty() {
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
        self.renew_base();
        self.reload_roots(Point::after(pc as u32))
    }

    pub(super) fn refresh_inputs(&mut self, pc: usize) -> Result<(), BackendCompileError> {
        self.renew_base();
        self.reload_roots(Point::before(pc as u32))
    }

    fn renew_base(&mut self) {
        if self.out.is_none() || !self.flow.body.banked() {
            return;
        }
        let base = self.header_word(self.runtime, offset_of!(JitBanks, roots));
        self.builder
            .def_var(self.root_base.expect("physical frame"), base);
    }

    fn reload_roots(&mut self, point: Point) -> Result<(), BackendCompileError> {
        if self.flow.body.refs.is_empty() {
            return Ok(());
        }
        let base = self.roots();
        self.live_roots(point, |this, slot, var, _| {
            let value = bank_word(&mut this.builder, base, slot)?;
            this.builder.def_var(var, value);
            Ok(())
        })
    }

    // Runtime takes the youngest frame into Scratch before it can collect.
    // The site is still required even though it owns no machine roots.
    pub(super) fn runtime_safepoint(&mut self, call: ir::Inst, _pc: usize) {
        self.register_safepoint(call, &[]);
    }

    fn register_safepoint(&mut self, call: ir::Inst, roots: &[(ir::StackSlot, u32)]) {
        if let Some(maps) = self.output.maps() {
            maps.safepoint(self.builder.func, call, roots, self.tail_slot);
        }
    }

    pub(super) fn private_safepoint(
        &mut self,
        call: ir::Inst,
        pc: usize,
        can_stop: bool,
    ) -> Result<Option<Suspended>, BackendCompileError> {
        if !can_stop || !self.flow.body.banked() {
            self.register_safepoint(call, &[]);
            return Ok(None);
        }
        if self.root_base.is_none() {
            return Err(internal_error("collecting call in an unframed leaf"));
        }
        let pc = pc as u32;
        let homes = placement::suspended(
            self.flow
                .body
                .ssa
                .local_roots
                .as_ref()
                .map(|facts| facts.map.as_ref()),
            self.outgoing_refs.start,
            pc,
            self.frame.groups.get(&pc).copied(),
            self.cancel,
        )?;
        let mut roots = Vec::with_capacity(homes.len());
        if !homes.is_empty() {
            let slot = self.spill_slot(homes.len());
            let base = self.roots();
            for (index, &home) in homes.iter().enumerate() {
                check_cancel(self.cancel)?;
                // A core's banked homes already occupy their stack-map
                // locations. An Entry must copy even unmodified inputs.
                let at = offset(home, self.pointer.bytes())?;
                let spill = if self.out.is_some() {
                    offset(index as u32, self.pointer.bytes())?
                } else {
                    at
                };
                roots.push((slot, spill as u32));
                let body = self.flow.body;
                if self.out.is_none()
                    && (home as usize) < body.ref_count
                    && body
                        .ssa
                        .local_roots
                        .as_ref()
                        .is_some_and(|facts| facts.usage[home as usize].writes == 0)
                {
                    continue;
                }
                let local = match self.root_bindings[home as usize] {
                    Root::Local(var) => Some(self.builder.use_var(var)),
                    Root::Bank if self.out.is_none() => continue,
                    Root::Bank => None,
                    _ => return Err(internal_error("collecting call in an unframed leaf")),
                };
                // The call already carries its final origin tag. Insert both
                // the bank read and spill before it, not just the store.
                let mut cursor = FuncCursor::new(self.builder.func);
                cursor.goto_inst(call);
                let value = local.unwrap_or_else(|| {
                    cursor
                        .ins()
                        .load(self.pointer, MemFlagsData::trusted(), base, at)
                });
                cursor.ins().stack_store(self.pointer, value, slot, spill);
            }
        }
        self.register_safepoint(call, &roots);
        // Protect a clearing loop from running on no-stop calls. For
        // straight-line restores the extra live register and branch cost
        // more than the short sequence itself.
        let mut next = 0;
        let has_loop = homes
            .iter()
            .copied()
            .chain([self.outgoing_refs.start])
            .any(|home| {
                let gap = next..home;
                next = home + 1;
                needs_clear_loop(gap)
            });
        let saved_epoch = has_loop.then(|| {
            // Capture before the actual transfer, alongside its spills. A
            // saturated counter can never prove that a child's banks are intact.
            let mut cursor = FuncCursor::new(self.builder.func);
            cursor.goto_inst(call);
            let epoch = cursor.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                self.vmctx,
                offset_of!(JitVmCtx, stop_epoch) as i32,
            );
            let limit = cursor.ins().iconst(types::I64, -2);
            cursor.ins().umin(epoch, limit)
        });
        Ok(Some(Suspended {
            homes,
            roots,
            saved_epoch,
        }))
    }

    pub(super) fn restore_suspended(
        &mut self,
        Suspended {
            homes,
            roots,
            saved_epoch,
        }: Suspended,
    ) -> Result<(), BackendCompileError> {
        let join = saved_epoch.map(|saved_epoch| {
            let current = self.builder.ins().load(
                types::I64,
                MemFlagsData::trusted(),
                self.vmctx,
                offset_of!(JitVmCtx, stop_epoch) as i32,
            );
            let stopped = self
                .builder
                .ins()
                .icmp(IntCC::NotEqual, current, saved_epoch);
            let restore = self.miss_block();
            let done = self.continuation();
            self.builder.ins().brif(stopped, restore, &[], done, &[]);
            self.enter_local(restore);
            done
        });
        self.renew_base();
        let base = self.roots();
        let mut next = 0;
        for (home, (slot, spill)) in homes.into_iter().zip(roots) {
            check_cancel(self.cancel)?;
            // An unmapped old word may now be a dangling address. Never
            // offer it to a later Runtime transition or grouped result.
            clear_words(&mut self.builder, base, next..home)?;
            next = home + 1;
            let binding = self.root_bindings[home as usize];
            if self.out.is_none() && matches!(binding, Root::Bank) {
                continue;
            }
            let value =
                self.builder
                    .ins()
                    .stack_load(self.pointer, self.pointer, slot, spill as i32);
            if self.out.is_some() {
                self.store_word(base, home, value)?;
            }
            if let Root::Local(var) = binding {
                self.builder.def_var(var, value);
            }
        }
        clear_words(&mut self.builder, base, next..self.outgoing_refs.start)?;
        if let Some(done) = join {
            self.builder.ins().jump(done, &[]);
            self.enter_local(done);
        }
        Ok(())
    }

    fn spill_slot(&mut self, count: usize) -> ir::StackSlot {
        // A public entry needs at most its largest suspended set. A core
        // reuses the fixed frame allocated at ingress without repacking it.
        let slot = *self
            .frame
            .roots
            .get_or_insert_with(|| stack_words(&mut self.builder, count));
        let size = &mut self.builder.func.sized_stack_slots[slot].size;
        *size = (*size).max(count as u32 * self.pointer.bytes());
        slot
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
        self.initialize_to(dst)?;
        self.staged_end = self.staged_end.max(dst + 1);
        Ok(())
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
        if self.staged_end > self.outgoing_refs.start {
            let roots = self.roots();
            clear_words(
                &mut self.builder,
                roots,
                self.outgoing_refs.start..self.staged_end,
            )?;
        }
        Ok(())
    }
}
