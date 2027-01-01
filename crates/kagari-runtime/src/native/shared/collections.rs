//! Read-only views over standard and custom collections in an immutable snapshot.
//! Only the small view is type-erased. Projected elements retain the original
//! snapshot independently of the view, including when the collection is a field.

pub mod sources;

use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    hash::Hash,
    sync::Arc,
};

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::ty::{NominalTy, Ty};

use crate::{
    api::engine::registration::{HostPackage, InstallError},
    heap::storage::native::{NativeEdges, NativePayload},
    native::provider::ProviderIndex,
};

use super::{Shared, Snapshot};

mod sealed {
    pub trait Key {}
}

/// A built-in key whose equality, ordering and hashing cannot invoke host code.
/// Hash collections also require the standard library's default hasher.
pub trait SharedKey: sealed::Key + Snapshot + Ord + Hash {}

macro_rules! keys {
    ($($ty:ty),+ $(,)?) => {$(
        impl sealed::Key for $ty {}

        impl SharedKey for $ty {}
    )+};
}

keys!((), bool, char, i8, i16, i32, i64, u8, u16, u32, u64, String);

/// A readonly view of a standard or custom snapshot list.
pub struct SharedList<T: Snapshot>(Arc<dyn List<T>>);

/// A readonly view of a standard or custom snapshot map.
pub struct SharedMap<K: SharedKey, V: Snapshot>(Arc<dyn Map<K, V>>);

/// A readonly view of a standard or custom snapshot set.
pub struct SharedSet<T: SharedKey>(Arc<dyn Set<T>>);

/// Only audited collection views may be installed through a generated declaration.
pub(crate) trait ViewPayload: NativePayload + Clone {
    const PREFIX: &'static str;
}

/// An installation descriptor issued by a typed collection projection.
/// Its Rust carrier identifies equivalent views only inside a single module.
#[derive(Clone, Copy)]
pub struct ViewStorage {
    carrier: TypeId,
    prefix: &'static str,
}

impl ViewStorage {
    pub(crate) fn of<V: ViewPayload>() -> Self {
        Self {
            carrier: TypeId::of::<V>(),
            prefix: V::PREFIX,
        }
    }

    /// For local deduplication only. Never include this identity in a script contract.
    pub fn carrier(self) -> TypeId {
        self.carrier
    }

    /// Generate the declaration name from the module's deterministic view order.
    pub fn name(self, ordinal: usize) -> String {
        format!("{}{ordinal}", self.prefix)
    }

    /// Resolve the exact closed declaration used by a projection's callbacks.
    pub fn index(self, index: &mut ProviderIndex, id: &DefinitionId) -> Result<(), InstallError> {
        index.insert_view(self, id)
    }

    /// Install this carrier under a declaration authorized by the Host package.
    pub fn bind(
        self,
        package: &mut HostPackage<'_>,
        id: &DefinitionId,
    ) -> Result<(), InstallError> {
        package.bind_view_storage(self, id)
    }

    pub(in crate::native) fn ty(self, id: &DefinitionId) -> Option<Ty> {
        let suffix = id.name()?.strip_prefix(self.prefix)?;
        if id.depth() != 1
            || id.kind() != Some(DefinitionKind::NativeType)
            || id.occurrence() != Some(0)
            || suffix.is_empty()
            || (suffix.len() > 1 && suffix.starts_with('0'))
            || !suffix.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        Some(Ty::native_object(NominalTy {
            declaration: id.clone(),
            arguments: Vec::new(),
            associated_types: Default::default(),
        }))
    }
}

// Cloning a view never requires the elements themselves to implement Clone.
macro_rules! view {
    ($name:ident<$($ty:ident: $bound:ident),+>) => {
        // SAFETY: The private trait objects only wrap Shared projections of
        // audited snapshot collections. Releasing the Arc drops no actor
        // edges and cannot run user code or reenter the heap.
        unsafe impl<$($ty: $bound),+> NativePayload for $name<$($ty),+> {
            const EDGES: Option<NativeEdges<Self>> = None;
        }

        impl<$($ty: $bound),+> ViewPayload for $name<$($ty),+> {
            const PREFIX: &'static str = stringify!($name);
        }

        impl<$($ty: $bound),+> Clone for $name<$($ty),+> {
            fn clone(&self) -> Self {
                Self(self.0.clone())
            }
        }

        impl<$($ty: $bound),+> $name<$($ty),+> {
            /// Return the number of elements, in Kagari's index width.
            pub fn len(&self) -> u64 {
                self.0.len() as u64
            }

            /// Whether this snapshot has no elements.
            pub fn is_empty(&self) -> bool {
                self.len() == 0
            }
        }
    };
}

view!(SharedList<T: Snapshot>);
view!(SharedMap<K: SharedKey, V: Snapshot>);
view!(SharedSet<T: SharedKey>);

impl<T: Snapshot> SharedList<T> {
    /// Retain the element at this index, or return None outside the list.
    pub fn get(&self, index: u64) -> Option<Shared<T>> {
        self.0.get(usize::try_from(index).ok()?)
    }
}

impl<K: SharedKey, V: Snapshot> SharedMap<K, V> {
    /// Retain the matching value, or return None for a missing key.
    pub fn get(&self, key: &K) -> Option<Shared<V>> {
        self.0.get(key)
    }

    /// Test for a key without retaining its value.
    pub fn contains_key(&self, key: &K) -> bool {
        self.0.contains_key(key)
    }
}

impl<T: SharedKey> SharedSet<T> {
    /// Test for membership without copying a key.
    pub fn contains(&self, value: &T) -> bool {
        self.0.contains(value)
    }
}

trait List<T: Snapshot>: Send + Sync {
    fn len(&self) -> usize;

    fn get(&self, index: usize) -> Option<Shared<T>>;
}

trait Map<K: SharedKey, V: Snapshot>: Send + Sync {
    fn len(&self) -> usize;

    fn get(&self, key: &K) -> Option<Shared<V>>;

    fn contains_key(&self, key: &K) -> bool;
}

trait Set<T: SharedKey>: Send + Sync {
    fn len(&self) -> usize;

    fn contains(&self, value: &T) -> bool;
}

macro_rules! list {
    ($source:ty $(, const $size:ident)?) => {
        // SAFETY: Standard list storage owns only snapshot elements. No
        // shared operation can resize, reorder or replace those elements.
        unsafe impl<T: Snapshot $(, const $size: usize)?> Snapshot for $source {}

        impl<T: Snapshot $(, const $size: usize)?> From<Shared<$source>> for SharedList<T> {
            fn from(source: Shared<$source>) -> Self {
                Self(Arc::new(source))
            }
        }

        impl<T: Snapshot $(, const $size: usize)?> List<T> for Shared<$source> {
            fn len(&self) -> usize {
                self.as_ref().len()
            }

            fn get(&self, index: usize) -> Option<Shared<T>> {
                let element = self.as_ref().get(index)?;
                // SAFETY: The element belongs to this exact immutable collection.
                // Retaining its root keeps both inline and allocated storage fixed.
                Some(unsafe { self.retain(element) })
            }
        }
    };
}

list!(Vec<T>);
list!(Box<[T]>);
list!([T; N], const N);
list!(VecDeque<T>);

macro_rules! keyed {
    ($map:ident, $set:ident) => {
        // SAFETY: Only standard storage, built-in keys and snapshot values
        // are reachable. In particular, no custom allocator or hasher is accepted.
        unsafe impl<K: SharedKey, V: Snapshot> Snapshot for $map<K, V> {}

        // SAFETY: The set has the same storage restrictions and owns only keys.
        unsafe impl<T: SharedKey> Snapshot for $set<T> {}

        impl<K: SharedKey, V: Snapshot> From<Shared<$map<K, V>>> for SharedMap<K, V> {
            fn from(source: Shared<$map<K, V>>) -> Self {
                Self(Arc::new(source))
            }
        }

        impl<T: SharedKey> From<Shared<$set<T>>> for SharedSet<T> {
            fn from(source: Shared<$set<T>>) -> Self {
                Self(Arc::new(source))
            }
        }

        impl<K: SharedKey, V: Snapshot> Map<K, V> for Shared<$map<K, V>> {
            fn len(&self) -> usize {
                self.as_ref().len()
            }

            fn get(&self, key: &K) -> Option<Shared<V>> {
                let value = self.as_ref().get(key)?;
                // SAFETY: This value is in the retained map. No insertion,
                // removal, resizing or rebalancing is possible after publication.
                Some(unsafe { self.retain(value) })
            }

            fn contains_key(&self, key: &K) -> bool {
                self.as_ref().contains_key(key)
            }
        }

        impl<T: SharedKey> Set<T> for Shared<$set<T>> {
            fn len(&self) -> usize {
                self.as_ref().len()
            }

            fn contains(&self, value: &T) -> bool {
                self.as_ref().contains(value)
            }
        }
    };
}

keyed!(HashMap, HashSet);
keyed!(BTreeMap, BTreeSet);
