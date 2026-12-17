//! Interpreter banks follow Compact. Only the counted-range cursor
//! extends the scalar locals before the canonical outgoing window.
use super::BodyFacts;
use kagari_bytecode::{program::CompactFunction, word::read::PreparedInstruction};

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
