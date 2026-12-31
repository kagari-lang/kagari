//! A dispatch root owns the active directory. An exact VM selection can
//! outlive that directory and follow only its own generated targets.
use std::sync::Arc;

use kagari_exec::ids::FunctionRef;

use super::{
    BodyId, BodyIndex, BodyLink, BodyRef, Descriptors, LinkError, PreparedFunc, ProgramImage,
    Resolved, Selection, Unit,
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
            && !Arc::ptr_eq(&self.symbols.image, &target.symbols.image)
    }
}

impl BodyRef {
    pub(crate) fn new(unit: &Arc<Unit>, local: BodyIndex) -> Self {
        let member = unit.position(local).expect("linked definition");
        Self {
            unit: Arc::clone(unit),
            member,
        }
    }

    #[inline]
    pub(crate) fn local(&self) -> BodyIndex {
        self.unit.members()[self.member].0
    }

    pub(crate) fn id(&self) -> BodyId {
        BodyId {
            image: self.unit.defining_image,
            local: self.local().index(),
        }
    }

    #[inline]
    pub(crate) fn function(&self) -> &PreparedFunc {
        &self.unit.members()[self.member].1
    }
}

impl Selection {
    pub(crate) fn resolved(&self) -> Resolved<'_> {
        Resolved {
            body: &self.body,
            descriptors: &self.descriptors,
        }
    }

    pub(crate) fn image_id(&self) -> u64 {
        self.descriptors.image_id()
    }
}

impl<'a> Resolved<'a> {
    pub(crate) fn function(self) -> &'a PreparedFunc {
        self.body.function()
    }

    pub(crate) fn capture(self) -> Selection {
        Selection {
            body: self.body.clone(),
            descriptors: self.descriptors.clone(),
        }
    }

    pub(crate) fn child(self, target: BodyIndex) -> Selection {
        let unit = &self.body.unit;
        let body = if let Some(member) = unit.position(target) {
            BodyRef {
                unit: unit.clone(),
                member,
            }
        } else {
            BodyRef::new(unit.child(target).expect("linked lexical edge"), target)
        };
        Selection {
            body,
            descriptors: self.descriptors.clone(),
        }
    }
}

impl ProgramImage {
    pub(crate) fn image_id(&self) -> u64 {
        self.descriptors.image_id()
    }

    pub(crate) fn lineage_id(&self) -> u64 {
        self.descriptors.lineage_id()
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.descriptors.epoch()
    }

    pub(crate) fn ordinary(&self, slot: FunctionRef) -> Option<&BodyRef> {
        Some(&self.active_funcs.get(slot.index())?.target)
    }

    pub(crate) fn resolve_named_body(&self, slot: FunctionRef) -> Option<Resolved<'_>> {
        Some(Resolved {
            body: self.ordinary(slot)?,
            descriptors: &self.descriptors,
        })
    }

    pub(crate) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        Some(self.ordinary(slot)?.function())
    }

    /// A private call can use the selected implementation only if every
    /// live caller agrees on the physical argument and result layout.
    pub(crate) fn inline_target(&self, slot: FunctionRef) -> Option<BodyIndex> {
        let row = self.active_funcs.get(slot.index())?;
        row.uniform_transport
            .then(|| row.target.function().native_index)
            .flatten()
    }

    pub(crate) fn direct_target(&self, slot: FunctionRef) -> Option<(BodyIndex, &PreparedFunc)> {
        let body = self.function(slot)?;
        Some((
            body.native_index
                .unwrap_or_else(|| BodyIndex::from_wire(slot)),
            body,
        ))
    }

    pub(crate) fn native_target(&self, address: BodyIndex) -> Option<Resolved<'_>> {
        let body = self.addresses.as_ref()?.get(address)?;
        Some(Resolved {
            body,
            descriptors: &self.descriptors,
        })
    }

    #[inline]
    fn resolve(&self, index: BodyIndex) -> Option<&BodyRef> {
        if let Some(addresses) = &self.addresses {
            return addresses.get(index);
        }
        self.ordinary(FunctionRef::new(index.index() as usize))
    }

    pub(crate) fn resolved(&self, index: BodyIndex) -> Resolved<'_> {
        Resolved {
            body: self.resolve(index).expect("admitted frame"),
            descriptors: &self.descriptors,
        }
    }

    #[inline]
    pub(crate) fn body(&self, index: BodyIndex) -> Option<&PreparedFunc> {
        Some(self.resolve(index)?.function())
    }

    #[cfg(test)]
    pub(crate) fn select(&self, index: BodyIndex) -> &Arc<Unit> {
        &self.resolved(index).body.unit
    }
}

#[cfg(test)]
impl Unit {
    pub(crate) fn select(self: &Arc<Self>, index: BodyIndex) -> &Arc<Self> {
        if self.body(index).is_some() {
            self
        } else {
            self.child(index).expect("linked child")
        }
    }
}
