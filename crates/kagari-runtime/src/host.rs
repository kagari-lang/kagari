//! Private compact Host authority. This module owns Rust payloads, not GC slots.
//!
//! Integration:
//! - Code installs Rust schemas and adapters in `HostBindings`, then uses
//!   `link_field` with the verified `HostFieldRef` and its full owner declaration.
//!   A linked `Arc<BoundHostField>` is an image/lease operand, not a runtime name lookup.
//!   Reuse the installation across reloads that preserve Host capability authority.
//! - Each VM creates a separate `HostStore::new(&bindings)`. Ordinary execution
//!   uses `store.access()`; scoped entry splits off the Host store and uses
//!   `store.scope_host(..., |access, scoped| ...)` with the other actor state
//!   behind a narrow VM facade. Do not give the callback an `&mut Vm` or return
//!   a raw internal Host token as its Rust-facing scoped argument.
//! - Heap/VM own the managed proxy and graph traversal. Store the opaque, drop-free
//!   `HostHandle` or an actor-local reference to it; do not mint handles from raw
//!   slab coordinates. Check entry through `HostAccess::validate_ingress` (or
//!   `admit_scoped` to obtain the internal token), and dispatch fields through
//!   the linked adapter and its checked carrier.
//! - A Host proxy is never ordinary script storage. Computation retention uses
//!   `check_retention` on every reachable Host proxy; it is not an access check.
//!   `HostHandle::kind` distinguishes scoped from durable even after revocation.
//!
//! Reference field adapters exchange owned String snapshots or already issued
//! durable Host tokens, never GC pointers or loans into a Rust payload.

pub(super) mod binding;
pub(super) mod store;

#[cfg(test)]
mod tests;

use std::{
    any::{Any, TypeId},
    collections::HashMap,
    marker::PhantomData,
    num::NonZeroU64,
    sync::Arc,
};

use kagari_base::identity::definition::DefinitionId;
use kagari_exec::declarations::{FieldDef, TypeDeclaration, host::HostFieldRef};
use kagari_types::ty::Ty;
use thiserror::Error;

use self::store::{ScopedPayload, Slot};

type DerivedFieldBinder =
    dyn FnOnce(&mut HostBindings, &HostFieldRef) -> Result<(), HostFault> + Send + Sync;

/// Rust field adapters for a Host payload. The installer supplies the exact
/// script declaration and checks the adapters against its authorized fields.
/// This trait does not declare a script type or grant access to a live payload.
///
/// The SDK registers the Rust name by default. A short name override must
/// agree with the last segment of an explicit canonical path.
///
/// ```compile_fail
/// use kagari_derive::HostType;
/// #[derive(HostType)]
/// #[kagari(name = "Player", path = "game::combat::Enemy")]
/// struct GamePlayer { hp: i32 }
/// ```
///
/// Unsupported field types must be skipped or bound with a manual adapter:
///
/// ```compile_fail,E0277
/// use kagari_derive::HostType;
/// #[derive(HostType)]
/// struct Player {
///     inventory: Vec<u8>,
/// }
/// ```
///
/// A field cannot be both skipped and readonly:
///
/// ```compile_fail
/// use kagari_derive::HostType;
/// #[derive(HostType)]
/// struct Player {
///     #[kagari(skip)]
///     #[kagari(readonly)]
///     hp: i32,
/// }
/// ```
pub trait HostType: Sized + Send + 'static {
    /// Script name relative to the registering module.
    const NAME: &'static str;
    /// Optional canonical declaration path required by this adapter.
    const PATH: Option<&'static str> = None;

    #[doc(hidden)]
    fn host_fields() -> Vec<HostField<Self>>;
}

/// Opaque adapter descriptor used by `#[derive(HostType)]`.
#[doc(hidden)]
pub struct HostField<T> {
    pub(crate) name: &'static str,
    pub(crate) definition: Option<FieldDef>,
    pub(crate) bind: Box<DerivedFieldBinder>,
    pub(crate) payload: PhantomData<fn(T)>,
}

/// An error raised by a Rust Host callback.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct HostError {
    message: String,
}

impl HostError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

type Payload = dyn Any + Send;
type Getter<T, V> = dyn Fn(&T) -> Result<V, HostError> + Send + Sync;
type Prepare<T, V> = dyn Fn(&T, V) -> Result<Commit<T>, HostError> + Send + Sync;
type Commit<T> = Box<dyn FnOnce(&mut T)>;
type ErasedGetter = dyn Fn(&Payload) -> Result<FieldValue, HostFault> + Send + Sync;
type ErasedPrepare =
    dyn Fn(&Payload, FieldValue) -> Result<Commit<Payload>, HostFault> + Send + Sync;

pub(super) enum HostRefValue {
    String(String),
    Handle(HostHandle),
}

pub(super) enum HostRefKind {
    String,
    Handle,
}

pub(super) enum FieldValue {
    Scalar(u64),
    Ref(HostRefValue),
}

/// Identity of one installed set of exact Rust schemas and field adapters.
pub(crate) struct HostBindings {
    registry: NonZeroU64,
    schemas: HashMap<DefinitionId, Arc<HostSchema>>,
    sdk_schemas: HashMap<TypeId, Arc<HostSchema>>,
    fields: HashMap<DefinitionId, Arc<BoundHostField>>,
}

/// Checked declaration and Rust payload type, owned by one installation.
#[derive(Debug)]
pub struct HostSchema {
    registry: NonZeroU64,
    declaration: TypeDeclaration,
    ty: Ty,
    rust_type: TypeId,
}

/// A nonreentrant adapter. Its only inputs are the installed Rust payload and,
/// for write preparation, the checked field value. Neither callback receives a VM.
pub struct HostFieldBinding<T, V> {
    get: Box<Getter<T, V>>,
    prepare: Option<Box<Prepare<T, V>>>,
}

/// Exact admission proof and callback pair retained by linked code.
pub(super) struct BoundHostField {
    schema: Arc<HostSchema>,
    field: FieldDef,
    get: Box<ErasedGetter>,
    prepare: Option<Box<ErasedPrepare>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostKind {
    Durable,
    Scoped,
}

/// Drop-free capability for an actor's managed Host proxy. Its schema is fixed
/// by the entry for this complete identity; reuse always changes the generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HostHandle {
    registry: NonZeroU64,
    actor: NonZeroU64,
    slot: u32,
    generation: u32,
    kind: HostKind,
    readonly: bool,
}

/// Dense actor-local slab; an empty actor allocates no payload storage.
pub(super) struct HostStore {
    registry: NonZeroU64,
    actor: NonZeroU64,
    slots: Vec<Slot>,
    free: Option<u32>,
}

/// Borrowed Host side of the actor during execution. Even during scoped entry
/// no Rust pointer to the caller's payload is stored in the actor.
pub(super) struct HostAccess<'scope> {
    store: &'scope mut HostStore,
    scoped: Option<ScopedPayload<'scope>>,
}

/// Invariant, call-local Rust capability. Only trusted VM ingress can turn this
/// into an internal proxy token, and the slot is revoked when the call returns.
pub(super) struct ScopedHost<'scope> {
    handle: HostHandle,
    brand: PhantomData<fn(&'scope mut ()) -> &'scope mut ()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostBorrow {
    Shared,
    Unique,
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum HostFault {
    #[error("invalid external Host schema")]
    InvalidSchema,
    #[error("duplicate installed Host schema")]
    DuplicateSchema,
    #[error("Host schema is not installed")]
    MissingSchema,
    #[error("Host schema does not match the expected schema")]
    SchemaMismatch,
    #[error("invalid or unreadable Host field")]
    InvalidField,
    #[error("Host field type has no supported Compact carrier")]
    UnsupportedFieldType,
    #[error("Host field adapter does not match the exact type or mutability")]
    FieldBindingMismatch,
    #[error("duplicate installed Host field binding")]
    DuplicateFieldBinding,
    #[error("Host field binding is not installed")]
    MissingFieldBinding,
    #[error("Rust payload type does not match the installed Host schema")]
    WrongRustType,
    #[error("Host capability belongs to a different installation")]
    RegistryMismatch,
    #[error("Host capability belongs to a different actor")]
    ActorMismatch,
    #[error("stale Host capability")]
    StaleHandle,
    #[error("Host capability is readonly")]
    Readonly,
    #[error("conflicting Host borrow")]
    BorrowConflict,
    #[error("scoped Host capability cannot be retained")]
    ScopedRetention,
    #[error("invalid scalar payload for the exact Host field type")]
    InvalidScalar,
    #[error("Host field write cancelled")]
    Cancelled,
    #[error("Host slot capacity exhausted")]
    SlotCapacity,
    #[error(transparent)]
    Callback(#[from] HostError),
}
