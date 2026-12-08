mod borrows;
pub mod fields;
pub(crate) mod installation;
mod registry;
mod views;
use crate::{
    Runtime,
    error::RuntimeError,
    error_trace::ErrorTrace,
    execution::roots::ExecutionRoots,
    host_scope::HostResourceScope,
    kernel::host::DerivedFieldBinder,
    metadata::{AbiFingerprint, TypeId},
    module::ExecutableModule,
    native::conversion::{arguments::ArgumentValues, context::ConversionContext},
    resource::ResourceState,
    value::{
        carriers::{RootedValue, ScopedValue},
        strings::StringObject,
        view::ValueView,
    },
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::declarations::host::HostTypePolicy;
use std::{
    cell::RefCell,
    collections::HashMap,
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Rust field adapters for a Host payload. The installer supplies the exact
/// script declaration and checks the adapters against its authorized fields.
/// This trait does not declare a script type or grant access to a live payload.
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
    #[doc(hidden)]
    fn host_fields() -> Vec<HostField<Self>>;
}

/// Opaque adapter descriptor used by `#[derive(HostType)]`.
#[doc(hidden)]
pub struct HostField<T> {
    pub(crate) name: &'static str,
    pub(crate) bind: Box<DerivedFieldBinder>,
    pub(crate) payload: PhantomData<fn(T)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostObjectId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostSchemaEpoch(u64);

impl HostSchemaEpoch {
    pub fn new(index: usize) -> Self {
        Self(index as u64)
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostRootHandle {
    owner: HostRegistryId,
    object_id: HostObjectId,
    type_id: TypeId,
    schema_epoch: HostSchemaEpoch,
    abi_fingerprint: AbiFingerprint,
    readonly: bool,
}

impl HostRootHandle {
    pub(crate) fn new(
        owner: HostRegistryId,
        object_id: HostObjectId,
        type_id: TypeId,
        schema_epoch: HostSchemaEpoch,
        abi_fingerprint: AbiFingerprint,
    ) -> Self {
        Self {
            owner,
            object_id,
            type_id,
            schema_epoch,
            abi_fingerprint,
            readonly: false,
        }
    }

    /// Whether this alias lacks write authority. Other aliases may still mutate the object.
    pub fn is_readonly(self) -> bool {
        self.readonly
    }

    fn readonly(self) -> Self {
        Self {
            readonly: true,
            ..self
        }
    }

    fn same_identity(self, other: Self) -> bool {
        self.owner == other.owner
            && self.object_id == other.object_id
            && self.type_id == other.type_id
            && self.schema_epoch == other.schema_epoch
            && self.abi_fingerprint == other.abi_fingerprint
    }

    pub fn object_id(self) -> HostObjectId {
        self.object_id
    }

    pub fn type_id(self) -> TypeId {
        self.type_id
    }

    pub fn schema_epoch(self) -> HostSchemaEpoch {
        self.schema_epoch
    }

    pub fn abi_fingerprint(self) -> AbiFingerprint {
        self.abi_fingerprint
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostFrameId(u64);

impl HostFrameId {
    pub fn new(index: usize) -> Self {
        Self(index as u64)
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BorrowEpoch(u64);

impl BorrowEpoch {
    pub fn new(index: usize) -> Self {
        Self(index as u64)
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostBorrowKind {
    Shared,
    Unique,
}

impl HostBorrowKind {
    pub fn satisfies(self, required: Self) -> bool {
        matches!(
            (self, required),
            (Self::Shared, Self::Shared)
                | (Self::Unique, Self::Shared)
                | (Self::Unique, Self::Unique)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameHostBorrowToken {
    owner: HostBorrowOwner,
    frame_id: HostFrameId,
    object_id: HostObjectId,
    borrow_kind: HostBorrowKind,
    type_id: TypeId,
    epoch: BorrowEpoch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FrameBorrowRecord {
    object_id: HostObjectId,
    borrow_kind: HostBorrowKind,
    type_id: TypeId,
}

#[derive(Debug)]
struct ActiveBorrowFrame {
    epoch: BorrowEpoch,
    borrows: Vec<FrameBorrowRecord>,
}

#[derive(Debug, Default)]
struct ObjectBorrowState {
    shared_count: usize,
    unique: bool,
}

#[derive(Debug, Default)]
struct HostBorrowState {
    next_frame_id: u64,
    next_epoch: u64,
    active_frames: HashMap<HostFrameId, ActiveBorrowFrame>,
    object_borrows: HashMap<HostObjectId, ObjectBorrowState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct HostBorrowOwner(u64);

impl Default for HostBorrowOwner {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("host borrow ownership exhausted"),
        )
    }
}

#[derive(Debug, Default)]
pub struct HostBorrowTable {
    owner: HostBorrowOwner,
    registry: Option<HostRegistryId>,
    state: RefCell<HostBorrowState>,
}

/// A scoped borrow into its table; it cannot keep the table alive after teardown.
///
/// ```compile_fail
/// use kagari_runtime::host::HostBorrowTable;
/// let table = HostBorrowTable::default();
/// let guard = table.enter_frame().unwrap();
/// drop(table);
/// drop(guard);
/// ```
#[derive(Debug)]
pub(crate) struct HostFrameMark {
    frame_id: HostFrameId,
    epoch: BorrowEpoch,
}

enum HostFrameAccess<'scope> {
    Owned(HostFrameMark),
    Borrowed(&'scope HostFrameMark),
}

pub struct HostCallGuard<'runtime> {
    table: &'runtime HostBorrowTable,
    resources: Option<&'runtime ResourceState>,
    frame: Option<HostFrameAccess<'runtime>>,
}

impl HostCallGuard<'_> {
    pub fn frame_id(&self) -> HostFrameId {
        self.mark().frame_id
    }

    pub fn epoch(&self) -> BorrowEpoch {
        self.mark().epoch
    }

    pub fn borrow_shared(
        &self,
        object_id: HostObjectId,
        type_id: TypeId,
    ) -> Result<FrameHostBorrowToken, RuntimeError> {
        self.table
            .borrow(self, object_id, HostBorrowKind::Shared, type_id)
    }

    pub fn borrow_unique(
        &self,
        object_id: HostObjectId,
        type_id: TypeId,
    ) -> Result<FrameHostBorrowToken, RuntimeError> {
        self.table
            .borrow(self, object_id, HostBorrowKind::Unique, type_id)
    }

    pub fn validate(
        &self,
        token: FrameHostBorrowToken,
        required_kind: HostBorrowKind,
    ) -> Result<(), RuntimeError> {
        if let Some(resources) = self.resources {
            resources.ensure_execution_allowed()?;
        }
        if token.frame_id != self.frame_id() {
            return Err(RuntimeError::expired_host_borrow(format!(
                "token frame {} does not match current frame {}",
                token.frame_id.index(),
                self.frame_id().index()
            )));
        }
        self.table.validate(token, required_kind)
    }
}

impl<'runtime> HostCallGuard<'runtime> {
    fn mark(&self) -> &HostFrameMark {
        match self.frame.as_ref().expect("live Host frame access") {
            HostFrameAccess::Owned(mark) => mark,
            HostFrameAccess::Borrowed(mark) => mark,
        }
    }

    pub(crate) fn into_mark(mut self) -> HostFrameMark {
        match self.frame.take().expect("live owned Host frame") {
            HostFrameAccess::Owned(mark) => mark,
            HostFrameAccess::Borrowed(_) => unreachable!("only owned admission can transfer"),
        }
    }

    pub(crate) fn borrow_mark(
        table: &'runtime HostBorrowTable,
        resources: &'runtime ResourceState,
        mark: &'runtime HostFrameMark,
    ) -> Self {
        Self {
            table,
            resources: Some(resources),
            frame: Some(HostFrameAccess::Borrowed(mark)),
        }
    }

    pub(crate) fn from_mark(
        table: &'runtime HostBorrowTable,
        resources: &'runtime ResourceState,
        mark: HostFrameMark,
    ) -> Self {
        Self {
            table,
            resources: Some(resources),
            frame: Some(HostFrameAccess::Owned(mark)),
        }
    }
}

impl Drop for HostCallGuard<'_> {
    fn drop(&mut self) {
        if let Some(HostFrameAccess::Owned(mark)) = self.frame.take() {
            self.table
                .leave_frame(mark.frame_id, mark.epoch, self.resources);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct HostRegistryId(u64);

impl Default for HostRegistryId {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("host registry identity exhausted"),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct HostError {
    message: String,
    trace: Option<Arc<ErrorTrace>>,
}

impl HostError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            trace: None,
        }
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.message.capacity()
    }

    pub fn trace(&self) -> Option<&Arc<ErrorTrace>> {
        self.trace.as_ref()
    }

    pub fn with_trace(mut self, trace: Arc<ErrorTrace>) -> Self {
        if self
            .trace
            .as_ref()
            .is_none_or(|previous| previous.frames.is_empty())
        {
            self.trace = Some(trace);
        }
        self
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Available only while a checked runtime host call is active.
pub struct HostCallContext<'a> {
    scope: HostResourceScope<'a>,
}

impl<'a> HostCallContext<'a> {
    pub(crate) fn new(
        runtime: &'a mut Runtime,
        args: &[RootedValue],
    ) -> Result<Self, RuntimeError> {
        Ok(Self {
            scope: runtime.host_scope(args)?,
        })
    }

    pub fn runtime(&self) -> &Runtime {
        self.scope.runtime()
    }

    pub fn runtime_mut(&mut self) -> &mut Runtime {
        self.scope.runtime_mut()
    }

    pub fn borrows(&self) -> HostCallGuard<'_> {
        self.scope.borrows()
    }

    pub(crate) fn borrow_root(
        &self,
        root: HostRootHandle,
        kind: HostBorrowKind,
    ) -> Result<FrameHostBorrowToken, RuntimeError> {
        if !self.runtime().host.matches_root(root) {
            return Err(RuntimeError::host_call_failure(
                "host root is not registered",
            ));
        }
        if kind == HostBorrowKind::Unique && root.is_readonly() {
            return Err(RuntimeError::host_call_failure(
                "host root handle is readonly",
            ));
        }
        let guard = self.borrows();
        guard
            .table
            .borrow(&guard, root.object_id, kind, root.type_id)
    }

    /// Protect a complete callback input pack in this invocation's suffix.
    pub fn retain_temporaries(
        &mut self,
        values: &[ValueView<'_>],
    ) -> Result<ArgumentValues<'a>, RuntimeError> {
        self.scope.retain_values(values)
    }

    pub fn import(&mut self, value: &RootedValue) -> Result<ValueView<'a>, RuntimeError> {
        self.scope.import(value)
    }

    pub fn protect(&mut self, value: &ValueView<'_>) -> Result<ValueView<'a>, RuntimeError> {
        self.scope.protect(value)
    }

    pub fn retain(&mut self, value: &ValueView<'_>) -> Result<RootedValue, RuntimeError> {
        self.scope.retain(value)
    }

    /// Allocate text in this callback's source without registering a Host root.
    pub fn allocate_string(&mut self, text: String) -> Result<ValueView<'a>, RuntimeError> {
        let execution = self.scope.execution_id();
        let runtime = self.runtime_mut();
        runtime.resources.poll_execution()?;
        runtime
            .memory
            .scope(&runtime.resources, |cx, roots| {
                ExecutionRoots::with(roots, cx, |slots| {
                    let value = ScopedValue::managed(StringObject::alloc(slots.scope(), text)?);
                    slots.protect_local(execution, value)
                })
            })
            .map_err(|error| runtime.managed_memory_error(error))
    }

    /// Borrow a protected String without copying it or registering a Host root.
    /// Runtime execution is unavailable until the text callback returns. The
    /// borrowed text cannot escape:
    /// ```compile_fail
    /// use kagari_runtime::{host::HostCallContext, value::view::ValueView};
    /// fn escape<'a>(cx: &mut HostCallContext<'a>, value: &ValueView<'a>) -> &'a str {
    ///     cx.read_string(value, |text| text).unwrap()
    /// }
    /// ```
    pub fn read_string<R>(
        &mut self,
        value: &ValueView<'_>,
        read: impl for<'text> FnOnce(&'text str) -> R,
    ) -> Result<R, RuntimeError> {
        self.scope.read_string(value, read)
    }

    pub(crate) fn validate_arguments(
        &mut self,
        values: &[ValueView<'_>],
    ) -> Result<(), RuntimeError> {
        self.scope.validate_values(values)
    }

    pub(crate) fn validate_result(&mut self, value: &ValueView<'_>) -> Result<(), RuntimeError> {
        self.scope.validate_result(value)
    }

    /// Build a managed callback result through the canonical converter. Publish
    /// into this Host scope before the child conversion and its arguments retire.
    pub fn convert_value(
        &mut self,
        owner: &ExecutableModule,
        convert: impl for<'conversion> FnOnce(
            &mut ConversionContext<'conversion>,
        ) -> Result<ValueView<'conversion>, RuntimeError>,
    ) -> Result<ValueView<'a>, RuntimeError> {
        self.scope.execute(&[], |runtime, _, result| {
            let mut conversion = ConversionContext::new(runtime, owner)?;
            let value = convert(&mut conversion)?;
            result.publish(conversion.runtime_mut(), &value)
        })
    }

    pub fn execution_time_millis(&self) -> Result<i64, RuntimeError> {
        self.runtime().execution_time_millis()
    }

    pub fn next_execution_random_u64(&self) -> Result<u64, RuntimeError> {
        self.runtime().next_execution_random_u64()
    }
}

#[derive(Debug)]
pub struct HostRegistry {
    owner: HostRegistryId,
    type_declarations: HashMap<DefinitionId, TypeId>,
    registered_types: HashMap<TypeId, RegisteredHostType>,
    // A retired entry stays vacant of a handle, but its ID remains reserved.
    roots: HashMap<HostObjectId, Option<HostRootHandle>>,
}

/// Runtime slots derived from checked declaration owners, without another schema
/// or Rust object store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RegisteredHostType {
    policy: HostTypePolicy,
    abi_fingerprint: AbiFingerprint,
}

#[derive(Debug)]
pub struct SharedHostRef<'host, T: ?Sized> {
    value: &'host T,
}

impl<'host, T: ?Sized> SharedHostRef<'host, T> {
    pub fn new(value: &'host T) -> Self {
        Self { value }
    }

    pub fn get(&self) -> &'host T {
        self.value
    }
}

#[derive(Debug)]
pub struct MutHostRef<'host, T: ?Sized> {
    value: &'host mut T,
}

impl<'host, T: ?Sized> MutHostRef<'host, T> {
    pub fn new(value: &'host mut T) -> Self {
        Self { value }
    }

    pub fn get(&self) -> &T {
        self.value
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.value
    }
}

#[cfg(test)]
mod tests;
