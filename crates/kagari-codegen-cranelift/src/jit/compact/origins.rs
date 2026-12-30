//! Carry typed call origins through machine layout. Only the finalized
//! call's post tag is a return address. Pre tags may describe argument moves.
#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;

use super::stack::{self, Evidence, Reach, Safepoint};
use crate::internal_error;
use cranelift_codegen::{
    CompiledCode, MachDebugTagPos,
    ir::{self, DebugTag, SourceLoc},
};
use cranelift_module::FuncId;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{
    JitTrap,
    origins::{FaultRange, Function, Part, Position, ReturnSite, StackMap, Transition},
};
use std::{
    mem,
    sync::{Arc, atomic::AtomicU32},
};

#[derive(Default)]
pub(super) struct Maps {
    pub(super) body: u32,
    pub(super) runtime_body: u32,
    pub(super) header: Arc<AtomicU32>,
    pub(super) label: Option<SourceLoc>,
    pub(super) stack: Evidence,
    tags: Vec<CallTag>,
    invalid_registration: bool,
    positions: Vec<Position>,
    faults: Vec<(JitTrap, u32)>,
    functions: Vec<(FuncId, Function)>,
}

struct CallTag {
    site: Option<Transition>,
    direct: Option<(FuncId, bool)>,
    safepoint: Option<Safepoint>,
}

impl Maps {
    // Allocate one optional source label after the last fault label.
    // Only annotate the unlabelled prefix. Never replace a fault site.
    pub(super) fn mark_header(&mut self, f: &mut ir::Function, block: ir::Block) {
        if !f.layout.is_block_inserted(block)
            || self.faults.len() >= SourceLoc::default().bits() as usize
        {
            return;
        }
        let label = SourceLoc::new(self.faults.len() as u32);
        let mut next = f.layout.first_inst(block);
        while let Some(inst) = next {
            if !f.srcloc(inst).is_default() {
                break;
            }
            f.set_srcloc(inst, label);
            self.label = Some(label);
            next = f.layout.next_inst(inst);
        }
    }

    pub(super) fn tag(&mut self, f: &mut ir::Function, call: ir::Inst, site: Transition) {
        self.attach(f, call, Some(site), None);
    }

    pub(super) fn helper(&mut self, f: &mut ir::Function, call: ir::Inst) {
        self.attach(f, call, None, None);
    }

    pub(super) fn direct(
        &mut self,
        f: &mut ir::Function,
        call: ir::Inst,
        site: Option<Transition>,
        target: FuncId,
        checked: bool,
    ) {
        self.attach(f, call, site, Some((target, checked)));
        if site == Some(Transition::Adapter) {
            self.safepoint(f, call, &[], None);
        }
    }

    fn attach(
        &mut self,
        f: &mut ir::Function,
        call: ir::Inst,
        site: Option<Transition>,
        direct: Option<(FuncId, bool)>,
    ) {
        if f.debug_tags.has(call) {
            self.invalid_registration = true;
            return;
        }
        let index = self.tags.len() as u32;
        self.tags.push(CallTag {
            site,
            direct,
            safepoint: None,
        });
        f.debug_tags.set(call, [DebugTag::User(index)]);
    }

    /// Keep the requested homes independent of Cranelift's sparse, coalesced
    /// bitsets. An intentional empty set still requires a registration.
    pub(super) fn safepoint(
        &mut self,
        f: &mut ir::Function,
        call: ir::Inst,
        roots: &[(ir::StackSlot, u32)],
        tail: Option<ir::StackSlot>,
    ) {
        if let [DebugTag::User(index)] = f.debug_tags.get(call)
            && let Some(tag) = self.tags.get_mut(*index as usize)
            && tag.safepoint.is_none()
            && let Some(plan) = Safepoint::register(f, call, roots, tail)
        {
            tag.safepoint = Some(plan);
        } else {
            self.invalid_registration = true;
        }
    }

    pub(super) fn position(&mut self, position: Position) -> u32 {
        let index = self.positions.len() as u32;
        self.positions.push(position);
        index
    }

    /// Function-local source labels are independent of return-address tags.
    /// Allocate in emission order so the first source location is zero.
    pub(super) fn fault(&mut self, trap: JitTrap, position: u32) -> SourceLoc {
        let index = self.faults.len() as u32;
        self.faults.push((trap, position));
        SourceLoc::new(index)
    }

    fn fault_ranges(&self, code: &CompiledCode) -> Result<Box<[FaultRange]>, BackendCompileError> {
        let mut ranges = Vec::new();
        for span in code.buffer.get_srclocs_sorted() {
            let loc = span.loc.as_abs();
            if loc.is_default() || Some(loc) == self.label {
                continue;
            }
            let &(trap, position) = self
                .faults
                .get(loc.bits() as usize)
                .ok_or_else(|| internal_error("unknown Compact fault origin"))?;
            ranges.push(FaultRange {
                start: span.start,
                end: span.end,
                trap,
                position,
            });
        }
        Ok(ranges.into_boxed_slice())
    }

    pub(super) fn record(
        &mut self,
        id: FuncId,
        code: &CompiledCode,
        function: &ir::Function,
        part: Part,
        reach: Reach,
    ) -> Result<(), BackendCompileError> {
        if self.invalid_registration {
            return Err(internal_error(
                "invalid Compact call or safepoint registration",
            ));
        }
        let layout = stack::checked_layout(code)?;
        let mut emitted = code.buffer.user_stack_maps().iter();
        let mut wide_roots = Vec::new();
        let mut tail = None;
        let bytes = code.code_info().total_size;
        let mut previous = 0;
        let mut returns = Vec::new();
        let mut direct = Vec::new();
        let mut helper = false;
        let mut calls = code.buffer.call_sites();
        for item in code.buffer.debug_tags() {
            if item.pos != MachDebugTagPos::PostCall {
                continue;
            }
            let [DebugTag::User(index)] = item.tags else {
                return Err(internal_error("unexpected Compact call origin"));
            };
            let tag = self
                .tags
                .get(*index as usize)
                .ok_or_else(|| internal_error("unknown Compact call origin"))?;
            if item.offset <= previous
                || calls.next().map(|call| call.ret_addr) != Some(item.offset)
                || !stack::is_call(code.buffer.data(), item.offset, tag.direct.is_some())
            {
                return Err(internal_error("unmatched Compact machine call"));
            }
            previous = item.offset;
            let map = match (tag.site, &tag.safepoint) {
                (Some(Transition::Poll(_) | Transition::ForLoopBackEdge(_)) | None, None) => {
                    StackMap::NONE
                }
                (
                    Some(
                        Transition::Adapter
                        | Transition::Private(_)
                        | Transition::Call(_)
                        | Transition::Effect(_),
                    ),
                    Some(plan),
                ) => {
                    let homes = plan.reconcile(layout, item.offset, &mut emitted)?;
                    if tail
                        .replace(homes.tail)
                        .is_some_and(|old| old != homes.tail)
                    {
                        return Err(internal_error("inconsistent Compact tail home"));
                    }
                    StackMap::encode(&homes.roots, &mut wide_roots).ok_or_else(|| {
                        internal_error("invalid Compact root offsets or wide pool")
                    })?
                }
                _ => return Err(internal_error("incorrect Compact safepoint inventory")),
            };
            if let Some((target, checked)) = tag.direct {
                direct.push((item.offset, target, checked));
            } else if !matches!(tag.site, Some(Transition::Private(_))) {
                helper = true;
            }
            if let Some(transition) = tag.site {
                returns.push(ReturnSite {
                    offset: item.offset,
                    transition,
                    map,
                });
            }
        }
        if calls.next().is_some() {
            return Err(internal_error("unaudited Compact machine call"));
        }
        if emitted.next().is_some() {
            return Err(internal_error("unexpected Compact user stack map"));
        }
        self.stack
            .record(id, reach, code, function, helper, direct.into_iter())?;
        let faults = self.fault_ranges(code)?;
        self.label = None;
        self.tags.clear();
        self.faults.clear();
        if faults.is_empty() {
            self.positions.clear();
        }
        self.functions.push((
            id,
            Function {
                start: 0,
                bytes,
                body: self.body,
                runtime_body: self.runtime_body,
                part,
                returns: returns.into_boxed_slice(),
                frame_span: layout.frame_to_fp_offset,
                tail_slot: tail.flatten(),
                wide_roots: wide_roots.into_boxed_slice(),
                faults,
                positions: mem::take(&mut self.positions).into_boxed_slice(),
            },
        ));
        Ok(())
    }

    pub(super) fn resolve(self, address: impl Fn(FuncId) -> usize) -> Vec<Function> {
        self.functions
            .into_iter()
            .map(|(id, mut f)| {
                f.start = address(id);
                f
            })
            .collect()
    }
}

/// Only an in-process image knows all final addresses at JIT finalization.
pub(super) enum Output<'a> {
    Standalone,
    Image(&'a mut Maps),
}

impl<'a> Output<'a> {
    pub(super) fn maps(&mut self) -> Option<&mut Maps> {
        match self {
            Self::Standalone => None,
            Self::Image(maps) => Some(maps),
        }
    }
}
