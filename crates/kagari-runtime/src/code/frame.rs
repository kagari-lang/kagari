//! Compact positions, including relocated counted-range cursors, keep
//! their wire coordinates. VM component homes follow the wire windows.
use super::{BodyFacts, ExecPc, PreparedFunc};
use kagari_bytecode::{
    program::CompactFunction, verify::frame::Access, word::read::PreparedInstruction,
};

pub(super) struct FrameLayout {
    pub ref_params: usize,
    pub scalar_params: usize,
    original: usize,
    appended: usize,
    outgoing: usize,
}

impl FrameLayout {
    pub(super) fn new(body: &CompactFunction, facts: &BodyFacts<'_>) -> Self {
        let (ref_params, scalar_params) = body.param_counts();
        Self {
            ref_params,
            scalar_params,
            original: body.scalars.len(),
            appended: facts.iteration.map_or(0, |plan| plan.locals().len()),
            outgoing: usize::from(body.max_out_scalars),
        }
    }

    pub(super) fn locals(&self) -> usize {
        self.original + self.appended
    }

    pub(super) fn extent(&self) -> usize {
        self.locals() + self.outgoing
    }

    pub(super) fn relocate(&self, record: &mut PreparedInstruction) {
        if self.appended != 0 {
            record.relocate_scalar_window(
                self.original..self.original + self.outgoing,
                self.appended,
            );
        }
    }
}

impl PreparedFunc {
    #[inline]
    pub(crate) fn component_banks(&self) -> [bool; 2] {
        [
            self.vm_extents[0] > self.bank_extents[0],
            self.vm_extents[1] > self.bank_extents[1],
        ]
    }

    #[inline]
    pub(crate) fn access(&self, pc: ExecPc) -> Option<&Access> {
        self.values.as_ref()?.access(pc.0 as usize)
    }

    #[inline]
    pub(crate) fn frame_extent(&self, native: bool) -> [usize; 2] {
        if native {
            [self.bank_extents[0], self.native_extent()]
        } else {
            self.vm_extents
        }
    }
}
