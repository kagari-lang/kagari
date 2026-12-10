//! Compact fact keys; only the enclosing projection owns a lowering and body identity.

use kagari_hir::hir::ids::{
    BodyOwner, ExprId, HirOwner, LocalId, LoweringId, ParamId, PatternId, PlaceId, TypeRefId,
};
use std::marker::PhantomData;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BodySlot<I>(u32, PhantomData<I>);

impl<I> BodySlot<I> {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

pub(crate) trait BodyNode: Copy {
    fn arena(self) -> LoweringId;

    fn body(self) -> Option<BodyOwner>;

    fn relative(self) -> BodySlot<Self>;
}

macro_rules! body_node {
    ($($id:ty),+) => {$(
        impl BodyNode for $id {
            fn arena(self) -> LoweringId {
                self.arena()
            }

            fn body(self) -> Option<BodyOwner> {
                match self.owner() {
                    HirOwner::Body(owner) => Some(owner),
                    HirOwner::Declaration => None,
                }
            }

            fn relative(self) -> BodySlot<Self> {
                BodySlot(u32::try_from(self.index()).expect("HIR slot fits u32"), PhantomData)
            }
        }
    )+};
}

body_node!(ExprId, LocalId, ParamId, PatternId, PlaceId, TypeRefId);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Dense<T>(Vec<Option<T>>);

impl<T> Dense<T> {
    pub(crate) fn insert(&mut self, index: usize, value: T) {
        if self.0.len() <= index {
            self.0.resize_with(index + 1, || None);
        }
        self.0[index] = Some(value);
    }

    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        self.0.get(index)?.as_ref()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &T> {
        self.0.iter().flatten()
    }
}

impl<T> Default for Dense<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}
