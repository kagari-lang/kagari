//! Immutable Rust snapshots. Every projection retains the original allocation.

pub mod collections;
pub mod projection;
#[cfg(test)]
mod tests;

use std::{ptr::NonNull, sync::Arc};

use crate::heap::storage::native::{NativeEdges, NativePayload};

use self::projection::SnapshotFields;
use super::{
    binding::storage::StorageType,
    managed::{ModuleRelative, NativeIdentity},
};

/// Immutable storage eligible for projection. Prefer the `SharedType` derive.
///
/// # Safety
/// All reachable fields and elements must themselves be snapshots. They must
/// remain at stable addresses under shared access, with no interior mutability,
/// pointers into other owners, references, VM roots or Host capabilities.
/// Destruction must only release owned snapshot data, on any thread, without
/// executing user code or reentering the VM. A manual implementation must
/// audit the entire graph, including storage hidden from script.
///
/// A lock is thread safe but permits replacing a selected value.
/// ```compile_fail,E0277
/// use kagari_derive::SharedType;
/// #[derive(SharedType)]
/// struct Config { #[kagari(skip)] value: std::sync::Mutex<String> }
/// ```
///
/// User destruction could reenter an actor while it retires the last handle.
/// ```compile_fail,E0119
/// use kagari_derive::SharedType;
/// #[derive(SharedType)]
/// struct Config { price: i32 }
/// impl Drop for Config { fn drop(&mut self) {} }
/// ```
pub unsafe trait Snapshot: Send + Sync + 'static {}

macro_rules! leaves {
    ($($ty:ty),+ $(,)?) => {$(
        // SAFETY: primitives and String own only immutable bits or bytes.
        unsafe impl Snapshot for $ty {}
    )+};
}

leaves!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    f32,
    f64,
    String
);

/// A snapshot record with a script name. The installation selects its owner.
pub trait SharedType: Snapshot + Sized {
    const NAME: &'static str;
    const PATH: Option<&'static str> = None;

    /// Register direct, readonly field selectors for this declaration.
    fn fields(fields: &mut SnapshotFields<Self>);
}

/// A derive-generated field selector, tied to the parent and member types.
pub struct SharedField<P: Snapshot, T: Snapshot>(for<'a> fn(&'a P) -> &'a T);

impl<P: Snapshot, T: Snapshot> SharedField<P, T> {
    /// Describe a direct immutable projection.
    ///
    /// # Safety
    /// The selector must borrow an actual field of its argument, without
    /// side effects or user callbacks. That field must remain at the same
    /// address for the lifetime of the enclosing allocation.
    #[doc(hidden)]
    pub const unsafe fn new(select: for<'a> fn(&'a P) -> &'a T) -> Self {
        Self(select)
    }

    pub(in crate::native) fn select<'a>(&self, owner: &'a Shared<P>) -> &'a T {
        (self.0)(owner.as_ref())
    }

    pub(in crate::native) fn project(&self, owner: &Shared<P>) -> Shared<T> {
        let target = self.select(owner);
        // SAFETY: the field contract guarantees a stable member of this owner.
        unsafe { owner.retain(target) }
    }
}

/// A strong share of immutable Rust storage, independent of any actor.
///
/// A projected child retains the whole allocation. Cloning this handle never
/// clones the Rust value. Even a single retained child can delay reclamation
/// of its entire table until the last owner releases it.
pub struct Shared<T: Snapshot> {
    owner: Arc<dyn Snapshot>,
    target: NonNull<T>,
}

// SAFETY: the owner and target are Send + Sync. The pointer is taken from
// an immutable borrow of the owner's stable graph. No public operation can
// detach the pointer from that owner, move the target or write through it.
// Destruction on another thread releases only the strong owner.
unsafe impl<T: Snapshot> Send for Shared<T> {}

// SAFETY: concurrent readers obtain only shared borrows. Snapshot excludes
// interior mutation throughout the graph, including the original allocation.
unsafe impl<T: Snapshot> Sync for Shared<T> {}

impl<T: SharedType> NativeIdentity for Shared<T> {
    type Origin = ModuleRelative;
    const NAME: &'static str = T::NAME;
    const PATH: Option<&'static str> = T::PATH;
}

// SAFETY: Snapshot excludes VM edges and user destruction throughout the
// retained graph. The collector only releases the handle's strong owner.
unsafe impl<T: SharedType> NativePayload for Shared<T> {
    const EDGES: Option<NativeEdges<Self>> = None;
}

impl<T: SharedType> StorageType for Shared<T> {
    const SNAPSHOT: bool = true;
}

impl<T: Snapshot> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            target: self.target,
        }
    }
}

impl<T: Snapshot> AsRef<T> for Shared<T> {
    fn as_ref(&self) -> &T {
        // SAFETY: constructors retain the owner of this exact target for
        // at least the returned borrow. All projections remain immutable.
        unsafe { self.target.as_ref() }
    }
}

impl<T: Snapshot> Shared<T> {
    /// Own a new immutable allocation.
    pub fn new(value: T) -> Self {
        Self::from_arc(Arc::new(value))
    }

    /// Share an existing allocation without moving its contents.
    pub fn from_arc(owner: Arc<T>) -> Self {
        let target = NonNull::from(owner.as_ref());
        Self { owner, target }
    }

    /// Retain a field using a selector generated by `#[derive(SharedType)]`.
    pub fn project<U: Snapshot>(&self, field: SharedField<T, U>) -> Shared<U> {
        field.project(self)
    }

    /// # Safety
    /// The target must be a field or element borrowed from this snapshot,
    /// with an address stable for the lifetime of the original root.
    unsafe fn retain<U: Snapshot>(&self, target: &U) -> Shared<U> {
        Shared {
            owner: self.owner.clone(),
            target: NonNull::from(target),
        }
    }
}
