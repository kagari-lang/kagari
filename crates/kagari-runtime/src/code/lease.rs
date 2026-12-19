//! A dispatch root owns the active directory. An exact VM selection can
//! outlive that directory and follow only its own generated targets.
use std::sync::Arc;

use kagari_exec::ids::FunctionRef;

use super::{
    BodyIndex, BodyLink, CodeLease, CompiledCode, Descriptors, Dispatch, LinkError, PreparedFunc,
    Storage,
};

impl BodyLink<'_> {
    pub(super) fn child(&mut self, body: BodyIndex) -> Result<(), LinkError> {
        let children = &mut self.children;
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

impl PreparedFunc {
    /// Only bodies prepared together share the verifier's frame plan.
    /// A stable ordinary slot may now cross plans in an active VM frame.
    #[inline]
    pub(crate) fn needs_transfer(&self, target: &Self) -> bool {
        (self.values.is_some() || target.values.is_some())
            && !Arc::ptr_eq(&self.symbols.version.image, &target.symbols.version.image)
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
            Storage::Unit(_) | Storage::Selected(_) => &CompiledCode::Bytecode,
        }
    }

    pub(crate) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        self.direct_target(slot).map(|(_, body)| body)
    }

    pub(crate) fn direct_target(&self, slot: FunctionRef) -> Option<(BodyIndex, &PreparedFunc)> {
        let active = self.dispatch().active_funcs.get(slot.index())?;
        let body = active.unit.as_ref()?.body(active.body)?;
        Some((
            body.native_index
                .unwrap_or_else(|| BodyIndex::from_wire(slot)),
            body,
        ))
    }

    /// Active constructors encode a native address. The escaped callable
    /// owns the definition and its local ordinal independently of this root.
    pub(crate) fn native_target(&self, address: BodyIndex) -> Option<(Arc<Self>, BodyIndex)> {
        let (unit, local) = self.dispatch().addresses.as_ref()?.get(address)?;
        Some((Arc::clone(unit), local))
    }

    fn definition(self: &Arc<Self>, index: BodyIndex) -> (&Arc<Self>, BodyIndex) {
        match &self.storage {
            Storage::Root(root) => root.resolve(index).expect("admitted body"),
            Storage::Selected(unit) => (unit, index),
            Storage::Unit(_) => (self, index),
        }
    }

    pub(crate) fn capture(self: &Arc<Self>, index: BodyIndex) -> (Arc<Self>, BodyIndex) {
        let (unit, local) = self.definition(index);
        (self.with_selection(unit), local)
    }

    pub(crate) fn child(self: &Arc<Self>, caller: BodyIndex, target: BodyIndex) -> Arc<Self> {
        let (owner, _) = self.definition(caller);
        let child = match &owner.storage {
            Storage::Unit(unit) if unit.body(target).is_none() => {
                unit.child(target).expect("linked exact edge")
            }
            _ => owner,
        };
        self.with_selection(child)
    }

    pub(crate) fn with_selection(self: &Arc<Self>, unit: &Arc<Self>) -> Arc<Self> {
        if Arc::ptr_eq(&self.descriptors, &unit.descriptors) {
            return Arc::clone(unit);
        }
        if let Storage::Selected(current) = &self.storage
            && Arc::ptr_eq(current, unit)
        {
            return Arc::clone(self);
        }
        Arc::new(Self {
            descriptors: Arc::clone(&self.descriptors),
            storage: Storage::Selected(Arc::clone(unit)),
        })
    }

    #[cfg(test)]
    pub(crate) fn select(self: &Arc<Self>, index: BodyIndex) -> &Arc<Self> {
        match &self.storage {
            Storage::Unit(unit) if unit.body(index).is_none() => {
                unit.child(index).expect("linked exact edge")
            }
            _ => self.definition(index).0,
        }
    }

    /// Diagnostics pair this ordinal with the defining symbol image.
    pub(crate) fn local_index(&self, index: BodyIndex) -> BodyIndex {
        match &self.storage {
            Storage::Root(root) => root.resolve(index).expect("selected body").1,
            _ => index,
        }
    }

    pub(crate) fn body(&self, index: BodyIndex) -> Option<&PreparedFunc> {
        match &self.storage {
            Storage::Root(root) => {
                let (owner, local) = root.resolve(index)?;
                owner.body(local)
            }
            Storage::Unit(unit) => unit.body(index),
            Storage::Selected(unit) => unit.body(index),
        }
    }
}

impl Dispatch {
    fn resolve(&self, index: BodyIndex) -> Option<(&Arc<CodeLease>, BodyIndex)> {
        if let Some(addresses) = &self.addresses {
            return addresses.get(index);
        }
        let active = self.active_funcs.get(index.index() as usize)?;
        Some((active.unit.as_ref()?, active.body))
    }
}
