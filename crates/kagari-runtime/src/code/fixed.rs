//! Fixed applications belong to the selected installation. The ordinary
//! script graph carries no authority to turn an edited function into an
//! intrinsic. Only a complete match against installed code enables that.
mod ranges;

use super::{LinkError, WireSlots};
use crate::native::binding::NativeBindings;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_exec::ids::FunctionRef;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct FixedSelection {
    pub(super) iterations: HashMap<FunctionRef, FunctionRef>,
}

impl FixedSelection {
    pub(super) fn admit(
        bindings: Option<&NativeBindings>,
        product: &VerifiedCompactProgram,
        optimize_iterations: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let Some(bindings) = bindings.filter(|b| !b.library_modules.is_empty()) else {
            return Ok(Self::default());
        };
        let iterations = if optimize_iterations {
            ranges::admit(product, bindings.official_core, cancel)?
        } else {
            HashMap::new()
        };
        Ok(Self { iterations })
    }

    pub(super) fn installed(&self, slots: &WireSlots) -> HashMap<FunctionRef, FunctionRef> {
        self.iterations
            .iter()
            .map(|(open, pull)| {
                (
                    slots[open.index()].expect("ordinary open"),
                    slots[pull.index()].expect("ordinary pull"),
                )
            })
            .collect()
    }
}
