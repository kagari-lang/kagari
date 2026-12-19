//! A dispatch root owns the active directory. An exact VM selection can
//! outlive that directory and follow only its own generated targets.
use std::sync::Arc;

use kagari_exec::ids::FunctionRef;

use super::{
    BodyIndex, BodyLink, BodyTable, CodeLease, CompiledCode, Descriptors, Dispatch, LinkError,
    PreparedFunc, Storage,
};

impl BodyLink<'_, '_> {
    pub(super) fn child(&mut self, body: BodyIndex) -> Result<(), LinkError> {
        let Some(children) = &mut self.children else {
            return Ok(());
        };
        children
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("lexical edge"))?;
        children.push(body);
        Ok(())
    }
}

impl Descriptors {
    pub(crate) fn image_id(&self) -> u64 {
        self.image_id
    }

    pub(crate) fn lineage_id(&self) -> u64 {
        self.lineage_id
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }
}

impl CodeLease {
    pub(crate) fn image_id(&self) -> u64 {
        self.descriptors.image_id()
    }

    pub(crate) fn lineage_id(&self) -> u64 {
        self.descriptors.lineage_id()
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.descriptors.epoch()
    }

    pub(super) fn dispatch(&self) -> &Dispatch {
        let Storage::Root(root) = &self.storage else {
            unreachable!("only an adopted root resolves ordinary slots")
        };
        root
    }

    pub(crate) fn compiled(&self) -> &CompiledCode {
        match &self.storage {
            Storage::Root(root) => &root.compiled,
            Storage::Unit(_) => &CompiledCode::Bytecode,
        }
    }

    /// The original transport of a native caller until backend cutover.
    pub(crate) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        self.direct_target(slot).map(|(_, body)| body)
    }

    pub(crate) fn direct_target(&self, slot: FunctionRef) -> Option<(BodyIndex, &PreparedFunc)> {
        let index = self.dispatch().active_funcs.get(slot.index())?.body;
        Some((index, self.body(index)?))
    }

    /// Select a verified lexical target or narrow a live frame before escape.
    pub(crate) fn select(self: &Arc<Self>, index: BodyIndex) -> &Arc<Self> {
        match &self.storage {
            Storage::Root(root) => match &root.bodies {
                BodyTable::Vm(units) => &units[index.index() as usize],
                BodyTable::Native(_) => self,
            },
            Storage::Unit(unit) => {
                if unit.body(index).is_some() {
                    self
                } else {
                    unit.child(index).expect("linked exact edge")
                }
            }
        }
    }

    pub(crate) fn body(&self, index: BodyIndex) -> Option<&PreparedFunc> {
        match &self.storage {
            Storage::Root(root) => match &root.bodies {
                BodyTable::Vm(units) => {
                    let Storage::Unit(unit) = &units.get(index.index() as usize)?.storage else {
                        unreachable!("linked VM directory")
                    };
                    unit.body(index)
                }
                BodyTable::Native(bodies) => bodies.get(index.index() as usize),
            },
            Storage::Unit(unit) => unit.body(index),
        }
    }
}
