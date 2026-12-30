//! Carry typed call origins through machine layout. Only the finalized
//! call's post tag is a return address. Pre tags may describe argument moves.
use super::stack::{Evidence, Reach};
use crate::internal_error;
use cranelift_codegen::{
    CompiledCode, MachDebugTagPos,
    ir::{self, DebugTag, SourceLoc},
};
use cranelift_module::FuncId;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{
    JitTrap,
    origins::{FaultRange, Function, Part, Position, ReturnSite, Transition},
};
use std::{
    mem,
    sync::{Arc, atomic::AtomicU32},
};

#[derive(Default)]
pub(super) struct Maps {
    pub(super) body: u32,
    pub(super) header: Arc<AtomicU32>,
    pub(super) label: Option<SourceLoc>,
    pub(super) stack: Evidence,
    tags: Vec<CallTag>,
    positions: Vec<Position>,
    faults: Vec<(JitTrap, u32)>,
    functions: Vec<(FuncId, Function)>,
}

struct CallTag {
    site: Option<Transition>,
    direct: Option<(FuncId, bool)>,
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
        self.attach(
            f,
            call,
            CallTag {
                site: Some(site),
                direct: None,
            },
        );
    }

    pub(super) fn helper(&mut self, f: &mut ir::Function, call: ir::Inst) {
        self.attach(
            f,
            call,
            CallTag {
                site: None,
                direct: None,
            },
        );
    }

    pub(super) fn direct(
        &mut self,
        f: &mut ir::Function,
        call: ir::Inst,
        site: Option<Transition>,
        target: FuncId,
        checked: bool,
    ) {
        self.attach(
            f,
            call,
            CallTag {
                site,
                direct: Some((target, checked)),
            },
        );
    }

    fn attach(&mut self, f: &mut ir::Function, call: ir::Inst, tag: CallTag) {
        let index = self.tags.len() as u32;
        self.tags.push(tag);
        f.debug_tags.set(call, [DebugTag::User(index)]);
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
        let bytes = code.code_info().total_size;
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
            if calls.next().map(|call| call.ret_addr) != Some(item.offset) {
                return Err(internal_error("unmatched Compact machine call"));
            }
            if let Some((target, checked)) = tag.direct {
                direct.push((item.offset, target, checked));
            } else if !matches!(tag.site, Some(Transition::Private(_))) {
                helper = true;
            }
            if let Some(transition) = tag.site {
                returns.push(ReturnSite {
                    offset: item.offset,
                    transition,
                });
            }
        }
        if calls.next().is_some() {
            return Err(internal_error("unaudited Compact machine call"));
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
                part,
                returns: returns.into_boxed_slice(),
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
