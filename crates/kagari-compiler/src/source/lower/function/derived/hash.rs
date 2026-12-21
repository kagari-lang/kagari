//! Hash one active case, using the ordinary tuple and Core enum combiner.

use super::DerivedCase;
use crate::source::lower::{
    completion::{
        Completion::{Diverged, Normal},
        Lowered,
    },
    state::FunctionLowerer,
};
use kagari_mir::instruction::MirValue;
use kagari_types::language::Protocol;

impl FunctionLowerer<'_, '_> {
    pub(super) fn derived_hash(&mut self, case: &DerivedCase<'_>, receiver: MirValue) -> Lowered {
        let variant = case.hash_prefix.zip(case.variant.map(|v| v.name.as_str()));
        let mut hashes = self.hash_inputs(case.len(), variant)?;
        let Normal(()) = case.for_each(self, [receiver], |this, ty, _, [value]| {
            hashes.push(this.lower_protocol(Protocol::Hash, ty, &[value], 0)?);
            Ok(())
        })?
        else {
            return Ok(Diverged);
        };
        self.combine_hashes(hashes).map(Normal)
    }
}
