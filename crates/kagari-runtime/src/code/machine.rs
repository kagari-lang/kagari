//! Native faults and closure constructors name bodies in the adopted view.
//! Ordinary slots do not cover generated children. Reuse holes only in a
//! new publication.
use super::{
    BodyIndex, CodeLease, LinkError, PreparedFunc, StaticBinding, Storage, WireSlots, poll,
    units::Unit,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::JitBody;
use rpds::VectorSync;
use std::sync::Arc;

#[derive(Clone, Debug)]
struct Address {
    unit: Arc<CodeLease>,
    local: BodyIndex,
    // Only the first member holds the incoming edge count of an SCC.
    users: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Addresses {
    rows: VectorSync<Option<Address>>,
    free: VectorSync<BodyIndex>,
}

fn exact(unit: &CodeLease) -> &Unit {
    let Storage::Unit(unit) = &unit.storage else {
        unreachable!("only linked definitions enter the address directory")
    };
    unit
}

fn address(body: &PreparedFunc) -> BodyIndex {
    body.native_index.expect("native body address")
}

fn head(unit: &CodeLease) -> BodyIndex {
    address(&exact(unit).members()[0].1)
}

impl Addresses {
    pub(super) fn get(&self, index: BodyIndex) -> Option<(&Arc<CodeLease>, BodyIndex)> {
        let row = self.rows.get(index.0 as usize)?.as_ref()?;
        Some((&row.unit, row.local))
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
    #[cfg(any(test, feature = "patch-tests"))]
    pub(super) fn remove(
        &mut self,
        unit: &CodeLease,
        retired: &mut Vec<u32>,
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
            let (owner, _) = self.get(index).unwrap();
            let owner = Arc::clone(owner);
            for child in exact(&owner).children() {
                poll(cancel)?;
                pending.push(head(child));
            }
            for (_, body) in exact(&owner).members() {
                poll(cancel)?;
                let key = address(body);
                self.rows.set_mut(key.0 as usize, None);
                self.free.push_back_mut(key);
                retired.push(key.0);
            }
        }
        Ok(())
    }

    pub(super) fn assign(
        &mut self,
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
                self.rows.push_back_mut(None);
                BodyIndex(index)
            };
            body.native_index = Some(index);
            if let Some(Some(input)) = projected.get_mut(i) {
                input.ssa.origin = Some(index.0);
            }
        }
        Ok(())
    }

    pub(super) fn retain(
        &mut self,
        unit: &Arc<CodeLease>,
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
                for &(local, ref body) in exact(unit).members() {
                    poll(cancel)?;
                    let key = address(body);
                    self.rows.set_mut(
                        key.0 as usize,
                        Some(Address {
                            local,
                            unit: Arc::clone(unit),
                            users: usize::from(key == root),
                        }),
                    );
                }
                for child in exact(unit).children() {
                    poll(cancel)?;
                    pending
                        .try_reserve(1)
                        .map_err(|_| LinkError::Allocation("native edges"))?;
                    pending.push(child);
                }
            }
            current = pending.pop();
        }
        Ok(())
    }

    pub(super) fn insert(
        &mut self,
        units: &[Arc<CodeLease>],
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
                let key = address(unit.body(BodyIndex(i as u32)).unwrap());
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
