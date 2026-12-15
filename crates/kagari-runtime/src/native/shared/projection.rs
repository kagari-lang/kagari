//! Stage each readonly field until all snapshot declarations are installed.

use std::marker::PhantomData;

use kagari_base::identity::ModuleIdentity;

use crate::native::provider::{Callback, ProviderIndex};

use super::{SharedField, SharedType, Snapshot, collections::ViewStorage};

type Prepare = Box<dyn FnOnce(&ProviderIndex) -> Option<Callback> + Send + Sync>;
type PrepareView = fn(&ProviderIndex, &ModuleIdentity) -> Option<Vec<ViewMethod>>;
type Field = (&'static str, Prepare, Vec<ViewRegistration>);

/// The index operation belongs to the indexing protocol, separate from
/// ordinary named operations on the view.
pub enum ViewMethod {
    Inherent(&'static str, Callback),
    Index(Callback),
}

/// Storage and readonly methods of one concrete view in its declaring module.
pub struct ViewRegistration {
    pub storage: ViewStorage,
    pub prepare: PrepareView,
}

/// Direct field selectors collected by the SharedType derive for one parent.
pub struct SnapshotFields<P: SharedType> {
    fields: Vec<Field>,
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
        let mut views = Vec::new();
        T::views(&mut views);
        self.fields
            .push((name, Box::new(move |index| T::prepare(index, field)), views));
    }

    /// Consume the selectors in declaration order. Each field lists the
    /// required view registrations from its outermost to its innermost view.
    pub fn into_fields(self) -> Vec<Field> {
        self.fields
    }
}

/// Only Runtime can supply the projection and its complete view chain.
pub(in crate::native) trait Projection: Snapshot + Sized {
    fn views(views: &mut Vec<ViewRegistration>);

    fn prepare<P: SharedType>(
        index: &ProviderIndex,
        field: SharedField<P, Self>,
    ) -> Option<Callback>;
}
