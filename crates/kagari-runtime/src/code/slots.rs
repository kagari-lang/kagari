//! Assign the initial ordinary slots in verified wire order.
use rpds::VectorSync;
use std::{collections::HashSet, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    patch::{Directory, Error},
    program::contract::BodyRole,
    verify::{VerifiedCompactProgram, VerifyError},
    wire::CompactCodecError,
};
use kagari_exec::{ids::FunctionRef, native_bundle::ReloadScope};

use super::{
    ActiveSlot, BodyIndex, BodyRef, Catalog, ClosureTarget, Labels, LinkError, SlotPlan, Unit,
    WireSlots, poll,
};

impl SlotPlan {
    pub(super) fn new(
        product: &VerifiedCompactProgram,
        patchable: bool,
        scope: Option<&ReloadScope>,
        libraries: Option<&HashSet<ModuleIdentity>>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let directory = if patchable {
            Directory::for_installation(product, libraries, cancel)
                .and_then(|directory| match (directory, scope) {
                    (Some(directory), Some(scope)) => {
                        directory.mount(product, scope.clone(), cancel).map(Some)
                    }
                    (directory, _) => Ok(directory),
                })
                .map_err(|error| match error {
                    Error::Codec(CompactCodecError::Cancelled)
                    | Error::Verify(VerifyError::Cancelled) => LinkError::Cancelled,
                    error => LinkError::PatchDirectory(Box::new(error)),
                })?
        } else {
            None
        };
        let mut catalog = match directory {
            Some(directory) => Catalog::Installed(Box::new(directory)),
            None => Catalog::fixed(product, cancel)?,
        };
        let program = product.program();
        let count = program.functions.len();
        let mut wire_to_stable = Vec::new();
        wire_to_stable
            .try_reserve_exact(count)
            .map_err(|_| LinkError::Allocation("wire slots"))?;
        wire_to_stable.resize(count, None);
        let mut stable_to_body = Vec::new();
        for (wire, body) in program.functions.iter().enumerate() {
            poll(cancel)?;
            if body.role != BodyRole::Ordinary {
                continue;
            }
            let index = u32::try_from(wire).map_err(|_| LinkError::FunctionSlotLimit)?;
            let slot = FunctionRef::new(stable_to_body.len());
            if let Catalog::Fixed { slots, .. } = &mut catalog {
                slots
                    .try_reserve(1)
                    .map_err(|_| LinkError::Allocation("function identity index"))?;
                slots.insert(body.identity.clone(), slot);
            }
            stable_to_body
                .try_reserve(1)
                .map_err(|_| LinkError::Allocation("stable slots"))?;
            stable_to_body.push(BodyIndex::new(index));
            wire_to_stable[wire] = Some(slot);
        }
        Ok(Self {
            catalog,
            wire_to_stable,
            stable_to_body,
        })
    }

    pub(super) fn bind(
        &self,
        owners: &[Arc<Unit>],
        image_id: u64,
        named: &HashSet<FunctionRef>,
        mut labels: Vec<Option<Arc<Labels>>>,
        cancel: &CancellationToken,
    ) -> Result<BindingPages, LinkError> {
        let mut bindings = BindingPages::default();
        for &body in &self.stable_to_body {
            poll(cancel)?;
            let wire = body.index() as usize;
            bindings.push(ActiveSlot {
                labels: labels.get_mut(wire).and_then(Option::take),
                target: BodyRef::new(&owners[wire], body),
                uniform_transport: true,
                named_callable: named.contains(&FunctionRef::new(wire)),
                introduced_in: image_id,
            })?;
        }
        Ok(bindings)
    }
}

impl ClosureTarget {
    pub(super) fn link(slots: &WireSlots, wire: FunctionRef) -> Self {
        slots[wire.index()].map_or_else(
            || ClosureTarget::Exact(BodyIndex::from_wire(wire)),
            ClosureTarget::Named,
        )
    }
}

// Keep a page contiguous. VectorSync shares the radix tree above it and
// copies just one path when a private draft first edits a shared page.
const PAGE: usize = 64;

#[derive(Debug, Clone)]
pub(super) struct Pages<T: Clone>(VectorSync<Vec<T>>);

impl<T: Clone> Default for Pages<T> {
    fn default() -> Self {
        Self(VectorSync::default())
    }
}

pub(super) type BindingPages = Pages<ActiveSlot>;

impl<T: Clone> Pages<T> {
    pub(super) fn len(&self) -> usize {
        self.0
            .last()
            .map_or(0, |last| (self.0.len() - 1) * PAGE + last.len())
    }

    pub(super) fn get(&self, slot: usize) -> Option<&T> {
        self.0.get(slot / PAGE)?.get(slot % PAGE)
    }

    pub(super) fn get_mut(&mut self, slot: usize) -> Option<&mut T> {
        self.0.get_mut(slot / PAGE)?.get_mut(slot % PAGE)
    }

    pub(super) fn push(&mut self, slot: T) -> Result<(), LinkError> {
        if self.0.last().is_none_or(|page| page.len() == PAGE) {
            self.0.push_back_mut(Vec::new());
        }
        let page = self.0.get_mut(self.0.len() - 1).expect("last binding page");
        page.try_reserve(1)
            .map_err(|_| LinkError::Allocation("binding page"))?;
        page.push(slot);
        Ok(())
    }
}

impl BindingPages {
    /// The verifier orders additions after existing slots. Replacements
    /// preserve the original handle identity and all prior callable demands.
    pub(super) fn install(
        &mut self,
        slot: FunctionRef,
        target: BodyRef,
        labels: Option<Arc<Labels>>,
    ) -> Result<(), LinkError> {
        if slot.index() == self.len() {
            self.push(ActiveSlot {
                introduced_in: target.id().image,
                target,
                labels,
                named_callable: false,
                uniform_transport: true,
            })
        } else {
            let row = self.get_mut(slot.index()).expect("verified replacement");
            row.uniform_transport &=
                row.target.function().transport() == target.function().transport();
            row.target = target;
            row.labels = labels;
            Ok(())
        }
    }

    pub(super) fn mark_named(&mut self, slot: FunctionRef) {
        if !self
            .get(slot.index())
            .expect("resolved slot")
            .named_callable
        {
            self.get_mut(slot.index())
                .expect("resolved slot")
                .named_callable = true;
        }
    }
}
