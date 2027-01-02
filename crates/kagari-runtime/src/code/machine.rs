//! The active root maps compact addresses to all reachable bodies.
//! Only native-enabled images use them for machine code. A later root
//! can reuse holes without disturbing exact selections in older roots.
#[cfg(any(
    feature = "debugger",
    all(feature = "wasm-backend", target_arch = "wasm32")
))]
use super::ProgramImage;
use super::{
    BodyIndex, BodyRef, LinkError, PreparedFunc, StaticBinding, WireSlots, patch::ChangedFacts,
    poll, slots::Pages, units::Unit,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::JitBody;
use rpds::VectorSync;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub(super) enum BodyAddress {
    Vm(BodyIndex),
    Native(BodyIndex),
}

impl PreparedFunc {
    #[inline]
    pub(crate) fn active_index(&self) -> BodyIndex {
        match self.address {
            BodyAddress::Vm(index) | BodyAddress::Native(index) => index,
        }
    }

    pub(crate) fn native_index(&self) -> Option<BodyIndex> {
        match self.address {
            BodyAddress::Vm(_) => None,
            BodyAddress::Native(index) => Some(index),
        }
    }
}

#[derive(Clone, Debug)]
struct Address {
    target: BodyRef,
    // Only the first member holds the incoming edge count of an SCC.
    users: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Addresses {
    rows: Pages<Option<Address>>,
    free: VectorSync<BodyIndex>,
}

fn head(unit: &Unit) -> BodyIndex {
    unit.members()[0].1.active_index()
}

#[cfg(any(
    feature = "debugger",
    all(feature = "wasm-backend", target_arch = "wasm32")
))]
impl ProgramImage {
    /// The active directory includes lexical children and static recipes.
    /// Addresses can be reused; report only the defining unit's identity.
    pub(crate) fn live_bodies(&self) -> impl Iterator<Item = &BodyRef> {
        let rows = &self.addresses.rows;
        (0..rows.len()).filter_map(|i| Some(&rows.get(i)?.as_ref()?.target))
    }
}

impl Addresses {
    /// A heap-only mock has a single member and no escaping owners.
    #[cfg(all(test, target_pointer_width = "64", target_endian = "little"))]
    pub(super) fn edit_fixture(
        &mut self,
        binding: &mut BodyRef,
        edit: impl FnOnce(&mut PreparedFunc),
    ) {
        let local = binding.local();
        let row = self
            .rows
            .get_mut(binding.function().active_index().index() as usize)
            .unwrap();
        let users = row.take().unwrap().users;
        let unit = Arc::get_mut(&mut binding.unit).unwrap();
        edit(unit.body_mut(local).unwrap());
        *row = Some(Address {
            target: binding.clone(),
            users,
        });
    }

    pub(super) fn get(&self, index: BodyIndex) -> Option<&BodyRef> {
        let row = self.rows.get(index.0 as usize)?.as_ref()?;
        Some(&row.target)
    }

    fn users(&mut self, index: BodyIndex) -> &mut usize {
        &mut self
            .rows
            .get_mut(index.0 as usize)
            .unwrap()
            .as_mut()
            .unwrap()
            .users
    }

    /// Count only routes from this root. An escaping value owns its unit directly.
    pub(super) fn remove(
        &mut self,
        unit: &Unit,
        mut changes: Option<&mut ChangedFacts>,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut pending = vec![head(unit)];
        while let Some(index) = pending.pop() {
            poll(cancel)?;
            let users = self.users(index);
            *users -= 1;
            if *users != 0 {
                continue;
            }
            let owner = self.get(index).unwrap().unit.clone();
            for child in owner.children() {
                poll(cancel)?;
                pending.push(head(child));
            }
            for (_, body) in owner.members() {
                poll(cancel)?;
                let key = body.active_index();
                if let Some(changes) = &mut changes {
                    changes.retire(self.get(key).unwrap().id(), key.index());
                }
                *self.rows.get_mut(key.0 as usize).expect("assigned address") = None;
                self.free.push_back_mut(key);
            }
        }
        Ok(())
    }

    pub(super) fn assign(
        &mut self,
        native: bool,
        bodies: &mut [PreparedFunc],
        projected: &mut [Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        for (i, body) in bodies.iter_mut().enumerate() {
            poll(cancel)?;
            let index = if let Some(&free) = self.free.last() {
                self.free.drop_last_mut();
                free
            } else {
                let index =
                    u32::try_from(self.rows.len()).map_err(|_| LinkError::FunctionSlotLimit)?;
                self.rows.push(None)?;
                BodyIndex(index)
            };
            body.address = if native {
                BodyAddress::Native(index)
            } else {
                BodyAddress::Vm(index)
            };
            if let Some(Some(input)) = projected.get_mut(i) {
                input.ssa.origin = Some(index.0);
            }
        }
        Ok(())
    }

    pub(super) fn retain(
        &mut self,
        unit: &Arc<Unit>,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let mut pending = Vec::new();
        let mut current = Some(unit);
        while let Some(unit) = current {
            poll(cancel)?;
            let root = head(unit);
            if self.get(root).is_some() {
                *self.users(root) += 1;
            } else {
                for (member, (_, body)) in unit.members().iter().enumerate() {
                    poll(cancel)?;
                    let key = body.active_index();
                    *self.rows.get_mut(key.0 as usize).expect("assigned address") = Some(Address {
                        target: BodyRef {
                            member,
                            unit: Arc::clone(unit),
                        },
                        users: usize::from(key == root),
                    });
                }
                for child in unit.children() {
                    poll(cancel)?;
                    pending
                        .try_reserve(1)
                        .map_err(|_| LinkError::Allocation("active edges"))?;
                    pending.push(child);
                }
            }
            current = pending.pop();
        }
        Ok(())
    }

    pub(super) fn insert(
        &mut self,
        units: &[Arc<Unit>],
        slots: &WireSlots,
        statics: &[StaticBinding],
        projected: &mut [Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        for (unit, slot) in units.iter().zip(slots) {
            poll(cancel)?;
            if slot.is_some() {
                self.retain(unit, cancel)?;
            }
        }
        for binding in statics {
            self.retain(&units[binding.initializer.0 as usize], cancel)?;
        }
        // A source-free producer may supply unreferenced generated bodies.
        // They have no callable entry and no future replacement to retire them.
        for (i, unit) in units.iter().enumerate() {
            poll(cancel)?;
            if slots[i].is_none() {
                let key = unit.body(BodyIndex(i as u32)).unwrap().active_index();
                if self.get(key).is_none() {
                    self.free.push_back_mut(key);
                    if let Some(input) = projected.get_mut(i) {
                        *input = None;
                    }
                }
            }
        }
        Ok(())
    }
}
