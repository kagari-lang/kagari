//! Stage each readonly field until all snapshot declarations are installed.

use std::marker::PhantomData;

use crate::native::provider::{Callback, ProviderIndex};

use super::{SharedField, SharedType, Snapshot};

type Prepare = Box<dyn FnOnce(&ProviderIndex) -> Option<Callback> + Send + Sync>;

/// Direct field selectors collected by the SharedType derive for one parent.
pub struct SnapshotFields<P: SharedType> {
    fields: Vec<(&'static str, Prepare)>,
    parent: PhantomData<fn() -> P>,
}

impl<P: SharedType> Default for SnapshotFields<P> {
    fn default() -> Self {
        Self {
            fields: Vec::new(),
            parent: PhantomData,
        }
    }
}

impl<P: SharedType> SnapshotFields<P> {
    /// Begin collecting the fields of a single Shared declaration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stage a named selector. Installation checks its result against the
    /// complete set of providers, independent of registration order.
    #[allow(
        private_bounds,
        reason = "only Runtime supplies checked projection adapters"
    )]
    pub fn add<T: Projection>(&mut self, name: &'static str, field: SharedField<P, T>) {
        self.fields
            .push((name, Box::new(move |index| T::prepare(index, field))));
    }

    /// Consume the selectors in declaration order. A missing preparation
    /// result rejects the field and its enclosing installation.
    pub fn into_fields(self) -> Vec<(&'static str, Prepare)> {
        self.fields
    }
}

/// A Rust-only projection can be retained without exposing an unchecked
/// getter. Such a field is staged too, so installation fails at its name.
pub(in crate::native) trait Projection: Snapshot + Sized {
    fn prepare<P: SharedType>(_: &ProviderIndex, _: SharedField<P, Self>) -> Option<Callback> {
        None
    }
}
