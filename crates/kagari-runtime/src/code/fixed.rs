//! Fixed applications belong to the selected installation. The ordinary
//! script graph carries no authority to turn an edited function into an
//! intrinsic. Only a complete match against installed code enables that.
mod ranges;

use super::{LinkError, demand, poll};
use crate::native::binding::NativeBindings;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    evidence::code::{self, Body, Comparison},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub(super) struct FixedBodies {
    records: HashMap<ConcreteFunctionIdentity, Body>,
    iterations: HashMap<ConcreteFunctionIdentity, ConcreteFunctionIdentity>,
}

#[cfg(any(test, feature = "patch-tests"))]
impl FixedBodies {
    pub(super) fn installed(
        &self,
        slots: &HashMap<ConcreteFunctionIdentity, FunctionRef>,
    ) -> HashMap<FunctionRef, FunctionRef> {
        self.iterations
            .iter()
            .map(|(open, pull)| (slots[open], slots[pull]))
            .collect()
    }
}

#[derive(Default)]
pub(super) struct FixedSelection {
    records: FixedBodies,
    pub(super) iterations: HashMap<FunctionRef, FunctionRef>,
}

impl FixedSelection {
    pub(super) fn admit(
        bindings: Option<&NativeBindings>,
        product: &VerifiedCompactProgram,
        optimize_iterations: bool,
        previous: Option<&FixedBodies>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let Some(bindings) = bindings.filter(|b| !b.library_modules.is_empty()) else {
            return Ok(Self::default());
        };
        let mut roots = Vec::new();
        for (i, body) in product.program().functions.iter().enumerate() {
            poll(cancel)?;
            if bindings.library_modules.contains(body.identity.module()) {
                roots.push(FunctionRef::new(i));
            }
        }
        let records = code::lexical(product, roots, cancel).map_err(demand::error)?;
        let iterations = if optimize_iterations {
            ranges::admit(product, bindings.official_core, cancel)?
        } else {
            HashMap::new()
        };
        let mut selected = HashMap::new();
        for (&open, &pull) in &iterations {
            poll(cancel)?;
            selected.insert(
                product.program().functions[open.index()].identity.clone(),
                product.program().functions[pull.index()].identity.clone(),
            );
        }
        if let Some(old) = previous {
            let mut comparison = Comparison::default();
            for (id, body) in &old.records {
                poll(cancel)?;
                let Some(current) = records.get(id) else {
                    return Err(LinkError::FixedImplementation(id.declaration.clone()));
                };
                if !comparison
                    .body(body, current, cancel)
                    .map_err(demand::error)?
                {
                    return Err(LinkError::FixedImplementation(id.declaration.clone()));
                }
            }
            for (open, pull) in &old.iterations {
                poll(cancel)?;
                if selected.get(open) != Some(pull) {
                    return Err(LinkError::FixedImplementation(open.declaration.clone()));
                }
            }
        }
        Ok(Self {
            records: FixedBodies {
                records,
                iterations: selected,
            },
            iterations,
        })
    }

    pub(super) fn finish(self) -> FixedBodies {
        self.records
    }
}
