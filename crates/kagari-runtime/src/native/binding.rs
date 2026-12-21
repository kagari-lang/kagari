//! Typed Native adapters and link-time matching against checked imports.

mod callback;
pub(crate) mod host;
mod link;
mod scalar;
pub(crate) mod storage;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    evidence::Target, program::contract::Native, verify::VerifiedCompactProgram,
};
use kagari_exec::{
    abi::representation::SlotBank,
    declarations::{
        NativeDeclaration,
        callable::CallableImplementation,
        host::{HostFunctionEffects, HostPassingStyle},
        native::BufferMethod,
        reference::ReferenceAccess,
    },
    heap::ArrayKind,
    jit::{
        InstalledOp, Intrinsic,
        text::{CharQuery, TextQuery},
    },
    layout::storage::PackedEnums,
    numeric_exec::method::NumericMethod,
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::{
    any::TypeId,
    cmp::Ordering,
    collections::{HashMap, HashSet, hash_map::Entry},
    convert::Infallible,
    fmt,
    marker::PhantomData,
    sync::Arc,
};
use thiserror::Error;

#[cfg(test)]
use crate::code::{CodeLease, interfaces::InterfaceTarget};
use crate::{
    code::aggregate::{NativeOptionLayout, NativeOrderingLayout},
    heap::{GcError, roots::Root, storage::NativeString},
    host::HostError,
    host::HostHandle,
    native::managed::ManagedType,
    scalar::Scalar,
    vm::{
        ExecutionError, Fault, TypedRoot,
        dto::{
            schema::DtoSchemas,
            types::{Codec, Dto, DtoReference},
        },
        native::{NativeCtx, guard::GuardOperation},
    },
};

use self::{
    carrier::{NativeReturn, NominalArguments, Output, Parameters, ReceiverLoan},
    host::HostAdapter,
    storage::{ManagedStorage, NativeStorageFault, StorageUse},
};
use super::{
    array::{ArrayOperation, PreparedArray, PreparedBuffer},
    task::{PreparedTaskOperation, TaskOperation},
};

/// A typed Native adapter failed before producing a script value.
#[derive(Debug, Clone, Error)]
#[non_exhaustive]
pub enum NativeFault {
    #[error("native call failed: {0}")]
    Failed(&'static str),

    #[error("native scalar argument has a noncanonical representation")]
    InvalidScalar,

    #[error(transparent)]
    Host(#[from] HostError),

    #[error(transparent)]
    Heap(#[from] GcError),

    #[error(transparent)]
    Storage(#[from] NativeStorageFault),

    #[error(transparent)]
    Execution(Arc<ExecutionError>),
}

impl From<Fault> for NativeFault {
    fn from(fault: Fault) -> Self {
        Self::Execution(Arc::new(ExecutionError {
            fault,
            location: None,
        }))
    }
}

impl NativeFault {
    pub(crate) fn into_fault(self) -> Fault {
        match self {
            Self::Execution(error) if error.location.is_none() => match Arc::try_unwrap(error) {
                Ok(error) => error.fault,
                Err(error) => Fault::NativeCallback(error),
            },
            Self::Execution(error) => Fault::NativeCallback(error),
            error => Fault::Native(error),
        }
    }
}

/// A synchronous Native callback over exact built-in argument and result carriers.
/// Tuples of scalars can be nested. A Host capability anywhere in the result
/// requires a Host callback with an authorized retention and borrow policy.
///
/// ```compile_fail,E0277
/// use kagari_runtime::compact::{HostDeclaration, HostOutput, NativeCtx, NativeFault, NativeFn};
/// use std::marker::PhantomData;
///
/// struct Escape<T>(PhantomData<T>);
///
/// impl<T: HostDeclaration> NativeFn for Escape<T> {
///     type Args = ();
///     type Output = (i32, (HostOutput<T>, bool));
///
///     fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<Self::Output, NativeFault> {
///         unreachable!()
///     }
/// }
/// ```
///
/// ```
/// use kagari_runtime::compact::{NativeCtx, NativeFault, NativeFn, NativeRef};
///
/// struct ByteLength;
///
/// impl NativeFn for ByteLength {
///     type Args = (&'static str,);
///     type Output = u64;
///
///     fn call<'call>(
///         cx: &mut NativeCtx<'call, '_>,
///         (text,): (NativeRef<'call, str>,),
///     ) -> Result<u64, NativeFault> {
///         Ok(cx.string(&text)?.len() as u64)
///     }
/// }
/// ```
#[allow(
    private_bounds,
    reason = "only runtime-owned Native carriers may cross the boundary"
)]
pub trait NativeFn {
    type Args: Parameters;
    type Output: NativeReturn;

    #[allow(
        private_interfaces,
        reason = "the private carrier projects an exact public argument type"
    )]
    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        args: <Self::Args as Parameters>::Decoded<'call>,
    ) -> Result<Self::Output, NativeFault>;
}

/// A provider with an edge-free loan on the first script argument. Only
/// cancellation is available while the payload is lent to Rust.
#[allow(
    private_bounds,
    reason = "only runtime-owned Native carriers may cross the boundary"
)]
pub trait NativeLoanFn {
    type Receiver: ReceiverLoan;
    type Args: Parameters;
    type Output: NativeReturn;

    #[allow(
        private_interfaces,
        reason = "private carriers project exact public arguments and loans"
    )]
    fn call<'call>(
        cancel: &CancellationToken,
        receiver: <Self::Receiver as ReceiverLoan>::Loan<'_>,
        args: <Self::Args as Parameters>::Decoded<'call>,
    ) -> Result<Self::Output, NativeFault>;
}

/// A shared Native receiver loan, checked against the authored access policy.
pub struct SharedReceiver<T>(PhantomData<T>);

/// An exclusive Native receiver loan, checked against the authored access policy.
pub struct MutableReceiver<T>(PhantomData<T>);

pub(crate) enum NativeOutput {
    Ordering(Ordering),
    Value(NativeValue),
    Option(Option<NativeValue>),
    Host(HostHandle),
    HostTuple(Box<[NativeOutput]>),
    ScalarResult(Result<u64, u16>),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ResultEncoding {
    Ordering,
    Direct,
    Never,
    Option,
    ScalarResult(&'static [&'static str]),
}

impl ResultEncoding {
    fn typed<R: Output>() -> Self {
        if TypeId::of::<R>() == TypeId::of::<Infallible>() {
            Self::Never
        } else if R::BOXED_OPTION {
            Self::Option
        } else {
            Self::Direct
        }
    }
}

pub(crate) enum NativeValue {
    Scalar(u64),
    String(String),
    FlatString(NativeString),
    // Sealed Runtime operations construct the known result directly.
    Ref(Root),
    // A provider can forward an existing root. Keep its actual type until
    // the linked result or Option payload has been checked.
    Managed(TypedRoot),
}

type NativeThunk = fn(NativeCtx<'_, '_>, [usize; 2]) -> Result<NativeOutput, NativeFault>;
pub(crate) type BoundThunk =
    dyn Fn(NativeCtx<'_, '_>, [usize; 2]) -> Result<NativeOutput, NativeFault> + Send + Sync;

/// A checked operation, before association with an authorized declaration.
/// Host policies, receiver loans and task operations have separate admission paths.
pub struct Operation(Adapter);

/// Select a typed adapter, including its managed storage and result codecs.
/// Pass this to a module selector or to `HostPackage::bind_native`.
pub fn typed<N: NativeFn>() -> Operation {
    typed_with::<N>(NativeInvoker::Plain)
}

fn typed_with<N: NativeFn>(invoker: fn(NativeThunk) -> NativeInvoker) -> Operation {
    Operation(Adapter::Exact {
        signature: signature::<N::Args, N::Output>(),
        receiver_access: None,
        invoker: invoker(invoke::<N>),
        encoding: ResultEncoding::typed::<N::Output>(),
        callbacks: Box::default(),
        storage: typed_storage::<N::Args, N::Output>().into_boxed_slice(),
    })
}

/// Only Runtime's checked carriers can produce an ordinary operation.
pub(crate) trait IntoOperation<A> {
    fn into_operation(self) -> Operation;
}

impl IntoOperation<()> for Operation {
    fn into_operation(self) -> Operation {
        self
    }
}

impl IntoOperation<()> for BufferMethod {
    fn into_operation(self) -> Operation {
        Operation(Adapter::Buffer(self))
    }
}

impl IntoOperation<()> for GuardOperation {
    fn into_operation(self) -> Operation {
        Operation(Adapter::Guard(self))
    }
}

impl IntoOperation<()> for ArrayOperation {
    fn into_operation(self) -> Operation {
        Operation(Adapter::Array(self))
    }
}

impl Operation {
    /// Reentrant providers pin their own ordered targets, independently of
    /// the product being installed. Only the test provider supports reentry.
    #[cfg(test)]
    pub(crate) fn with_callbacks(mut self, contracts: Vec<(Target, Signature)>) -> Self {
        let Adapter::Exact { callbacks, .. } = &mut self.0 else {
            panic!("callbacks require a typed thunk")
        };
        *callbacks = contracts.into_boxed_slice();
        self
    }

    fn exact(signature: Signature, invoker: NativeInvoker, encoding: ResultEncoding) -> Self {
        Self(Adapter::Exact {
            signature,
            receiver_access: None,
            invoker,
            encoding,
            callbacks: Box::default(),
            storage: Box::default(),
        })
    }

    /// A sealed, argument-free failure has no callback or successful result.
    pub(super) fn failure(message: &'static str) -> Self {
        Self::exact(
            signature::<(), Infallible>(),
            NativeInvoker::Failure(message),
            ResultEncoding::Never,
        )
    }

    pub(super) fn numeric(method: NumericMethod) -> Self {
        let (params, result) = match method {
            NumericMethod::Integer(contract) => {
                let params = contract.parameters();
                (params.map(Ty::builtin).to_vec(), params[0])
            }
            NumericMethod::Min(ty) | NumericMethod::Max(ty) => (vec![Ty::builtin(ty); 2], ty),
            NumericMethod::Clamp(ty) => (vec![Ty::builtin(ty); 3], ty),
            NumericMethod::Abs(width) | NumericMethod::Sqrt(width) => {
                let ty = width.builtin_type();
                (vec![Ty::builtin(ty)], ty)
            }
        };
        Self::exact(
            Signature {
                params,
                result: Ty::builtin(result),
            },
            NativeInvoker::Scalar(ScalarPrimitive::Numeric(method)),
            ResultEncoding::Direct,
        )
    }

    /// Only the bundled slice adapter may opt into a shared short result.
    pub(super) fn string_slice<N>() -> Self
    where
        N: NativeFn<Args = (&'static str, u64, u64), Output = NativeString>,
    {
        typed_with::<N>(NativeInvoker::StringSlice)
    }

    pub(super) fn string_compare(result: Ty) -> Self {
        let params = vec![Ty::builtin(BuiltinType::String); 2];
        Self::exact(
            Signature { params, result },
            NativeInvoker::StringCompare,
            ResultEncoding::Ordering,
        )
    }

    pub(super) fn text(query: TextQuery) -> Self {
        let signature = match query {
            TextQuery::Byte => signature::<(&str, u64), u8>(),
            TextQuery::Char => signature::<(&str, u64), char>(),
            TextQuery::Boundary => signature::<(&str, u64), bool>(),
            TextQuery::Count => signature::<(&str,), u64>(),
            TextQuery::Empty => signature::<(&str,), bool>(),
            TextQuery::StartsWith | TextQuery::EndsWith => signature::<(&str, &str), bool>(),
        };
        Self::exact(
            signature,
            NativeInvoker::Scalar(ScalarPrimitive::Text(query)),
            ResultEncoding::Direct,
        )
    }

    pub(super) fn character(query: CharQuery) -> Self {
        let signature = match query {
            CharQuery::Code => signature::<(char,), u32>(),
            CharQuery::Utf8 | CharQuery::Utf16 => signature::<(char,), u64>(),
            CharQuery::Ascii(_) => signature::<(char,), bool>(),
        };
        Self::exact(
            signature,
            NativeInvoker::Scalar(ScalarPrimitive::Character(query)),
            ResultEncoding::Direct,
        )
    }

    pub(super) fn string_length() -> Self {
        Self::exact(
            signature::<(&str,), u64>(),
            NativeInvoker::Scalar(ScalarPrimitive::StringLength),
            ResultEncoding::Direct,
        )
    }

    pub(crate) fn bound(
        signature: Signature,
        invoke: Arc<BoundThunk>,
        encoding: ResultEncoding,
    ) -> Self {
        Self::exact(signature, NativeInvoker::Bound(invoke), encoding)
    }
}

type HostTextSink = dyn Fn(&str, &CancellationToken) -> Result<(), HostError> + Send + Sync;

pub(crate) const INVALID_OFFSET: NativeFault = NativeFault::Failed("invalid String cursor offset");

/// The provider distinguishes text and array inputs even though the
/// linked code can use the same physical length operation for both.
#[derive(Clone, Copy)]
pub(crate) enum ScalarPrimitive {
    Numeric(NumericMethod),
    Text(TextQuery),
    Character(CharQuery),
    StringLength,
    ArrayLength,
    Read(ArrayKind),
}

impl ScalarPrimitive {
    pub(crate) fn lower(self, dst: u32) -> InstalledOp {
        match self {
            Self::Text(query) => InstalledOp::Intrinsic(Intrinsic::Text(query), dst),
            Self::Character(query) => InstalledOp::Intrinsic(Intrinsic::Character(query), dst),
            Self::Numeric(method) => InstalledOp::Intrinsic(Intrinsic::Numeric(method), dst),
            Self::StringLength | Self::ArrayLength => {
                InstalledOp::Intrinsic(Intrinsic::Length, dst)
            }
            Self::Read(element) => InstalledOp::ReadScalar(element, dst),
        }
    }
}

#[derive(Clone)]
pub(crate) enum NativeInvoker {
    Plain(NativeThunk),
    Failure(&'static str),
    StringSlice(NativeThunk),
    StringCompare,
    Bound(Arc<BoundThunk>),
    HostText(Arc<HostTextSink>),
    HostHandles(HostAdapter),
    Array(PreparedArray),
    Buffer(PreparedBuffer),
    Guard(GuardOperation),
    Scalar(ScalarPrimitive),
    Task(PreparedTaskOperation),
}

impl NativeInvoker {
    /// Project only direct scalar replies. Buffer holes and packed enum
    /// carriers need their installed reference or group result instead.
    pub(crate) fn scalar_op(&self, dst: u32) -> Option<InstalledOp> {
        match self {
            Self::Scalar(kind) => Some(kind.lower(dst)),
            Self::Buffer(buffer) => match (buffer.operation, buffer.storage.logical()) {
                (BufferMethod::Capacity, _) => Some(InstalledOp::Intrinsic(Intrinsic::Length, dst)),
                (BufferMethod::Read, kind)
                    if !matches!(
                        kind,
                        ArrayKind::Unit | ArrayKind::Never | ArrayKind::Ref | ArrayKind::Wide
                    ) =>
                {
                    Some(InstalledOp::ReadScalar(kind, dst))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

impl fmt::Debug for NativeInvoker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Plain(_) => "Plain",
            Self::Failure(_) => "Failure",
            Self::StringSlice(_) => "StringSlice",
            Self::StringCompare => "StringCompare",
            Self::Bound(_) => "Bound",
            Self::HostText(_) => "HostText",
            Self::HostHandles(_) => "HostHandles",
            Self::Array(_) => "Array",
            Self::Buffer(_) => "Buffer",
            Self::Guard(_) => "Guard",
            Self::Scalar(_) => "Scalar",
            Self::Task(_) => "Task",
        })
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct PreparedNativeCall {
    pub(crate) invoker: NativeInvoker,
    // Only the internal contract witnesses invoke a callback by ordinal.
    #[cfg(test)]
    pub(crate) selected: Box<[(InterfaceTarget, Option<Arc<CodeLease>>)]>,
    pub(crate) signature: Signature,
    pub(crate) argument_counts: [usize; 2],
    /// Exact managed payloads by source parameter, empty for calls without them.
    pub(crate) payload_tags: Box<[Option<u16>]>,
    pub(crate) result: PreparedNativeResult,
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(crate) enum PreparedNativeResult {
    Never,
    Unit,
    Scalar,
    /// A direct scalar from Rust wrapped in the linked interface application.
    ScalarInterface {
        receiver: Ty,
        application: u32,
    },
    Host,
    Ref {
        encoding: PreparedRefResult,
        vtable: Option<u32>,
    },
}

impl PreparedNativeResult {
    /// Exact tags of a fieldless Ordering and its optional one-edge wrapper.
    /// Adapted results must still follow ordinary interface construction.
    pub(crate) fn ordering_leaf(&self) -> Option<NativeOrderingLayout> {
        match self {
            Self::Ref {
                encoding: PreparedRefResult::Ordering(layout),
                vtable: None,
            } => Some(*layout),
            _ => None,
        }
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(crate) enum PreparedRefResult {
    Ordering(NativeOrderingLayout),
    /// The concrete carrier before a possible interface conversion.
    Direct(Ty),
    /// The linked Some payload, even if the provider returns a retained root.
    Option(NativeOptionLayout, Ty),
    ScalarResult {
        error_variants: usize,
    },
}

/// The exact script-side type of a provider's borrowed or returned reference.
pub(crate) trait ReferenceType: 'static {
    fn ty() -> Ty;
}

impl<T: DtoReference> ReferenceType for Dto<T> {
    fn ty() -> Ty {
        <T as Codec>::ty()
    }
}

impl<T: ManagedType> ReferenceType for T {
    fn ty() -> Ty {
        Ty::native_object(NominalTy {
            declaration: T::TARGET.declaration(),
            arguments: T::type_arguments(),
            associated_types: Default::default(),
        })
    }
}

/// Parameter marker for a managed Native payload of this exact installed type.
pub struct Managed<T>(PhantomData<T>);

/// Parameter marker for a checked array of one exact scalar type.
pub struct NativeArray<T>(PhantomData<T>);

impl<T: Scalar> ReferenceType for NativeArray<T> {
    fn ty() -> Ty {
        Ty::array(Box::new(Ty::builtin(T::TYPE)))
    }
}

/// Identifies a top-level script aggregate by its owning package, module, and name.
pub trait NativeNominalSchema: 'static {
    const PACKAGE: &'static str;
    const MODULE: &'static [&'static str];
    const NAME: &'static str;
}

pub(crate) fn nominal_declaration<S: NativeNominalSchema>(kind: DefinitionKind) -> DefinitionId {
    let owner =
        ModuleIdentity::new(S::PACKAGE, S::MODULE).expect("bounded Native aggregate module path");
    DefinitionId::root(owner)
        .and_then(|root| root.child(kind, S::NAME, 0))
        .expect("bounded top-level Native aggregate identity")
}

/// A checked script enum application. Argument carriers in `A` describe
/// its exact type arguments, independently of the active variant.
pub struct NativeEnum<S, A = ()>(PhantomData<fn() -> (S, A)>);

impl<S: NativeNominalSchema, A: NominalArguments + 'static> ReferenceType for NativeEnum<S, A> {
    fn ty() -> Ty {
        Ty::enumeration(nominal_type::<S, A>(DefinitionKind::Enum))
    }
}

/// A checked ordinary script struct argument or result. The marker preserves
/// its identity when forwarding an existing reference without an owned codec.
pub struct NativeStruct<S, A = ()>(PhantomData<fn() -> (S, A)>);

impl<S: NativeNominalSchema, A: NominalArguments + 'static> ReferenceType for NativeStruct<S, A> {
    fn ty() -> Ty {
        Ty::structure(nominal_type::<S, A>(DefinitionKind::Struct))
    }
}

fn nominal_type<S: NativeNominalSchema, A: NominalArguments>(kind: DefinitionKind) -> NominalTy {
    NominalTy {
        declaration: nominal_declaration::<S>(kind),
        arguments: A::types(),
        associated_types: Default::default(),
    }
}

/// An opaque, rooted return value created by the checked Native context.
pub struct ManagedOutput<T>(TypedRoot, PhantomData<T>);

/// A rooted `Future<T>` minted by the checked Native context.
pub struct PendingNative<T>(Root, PhantomData<fn() -> T>);

impl<T> PendingNative<T> {
    pub(crate) fn new(root: Root) -> Self {
        Self(root, PhantomData)
    }
}

impl<T> ManagedOutput<T> {
    pub(crate) fn into_root(self) -> TypedRoot {
        self.0
    }

    // Keep the real type for the consumer. Querying a provider marker
    // again cannot authenticate a previously linked result.
    pub(crate) fn new(root: TypedRoot) -> Self {
        Self(root, PhantomData)
    }
}

/// A concrete script function parameter, not an implicit trait-operation witness.
#[cfg(test)]
pub(crate) struct Script<A, R>(PhantomData<fn(A) -> R>);

/// A coordinate minted by the exact adapter decoder and branded to this call.
/// It neither lends the bank nor retains the referenced object on its own.
pub struct NativeRef<'call, T: ?Sized> {
    index: usize,
    parameter: usize,
    brand: PhantomData<fn(&'call T) -> &'call T>,
}

impl<T: ?Sized> NativeRef<'_, T> {
    pub(crate) fn parameter(&self) -> usize {
        self.parameter
    }

    pub(crate) fn index(&self) -> usize {
        self.index
    }
}

#[derive(Default, Debug)]
pub(crate) struct NativeBindings {
    providers: HashMap<DefinitionId, Provider>,
    /// Only verified provider cohorts restrict Script replacement. Membership
    /// does not authorize a callback or prove the contents of an application.
    pub(crate) library_modules: HashSet<ModuleIdentity>,
    /// Trusted executable reference for comparing concrete applications.
    pub(crate) official_core: Option<&'static VerifiedCompactProgram>,
    storage: ManagedStorage,
    pub(crate) dtos: DtoSchemas,
}

#[derive(Debug)]
struct Provider {
    authorized: NativeDeclaration,
    adapter: Adapter,
}

#[derive(Debug)]
enum Adapter {
    Exact {
        signature: Signature,
        receiver_access: Option<ReferenceAccess>,
        invoker: NativeInvoker,
        encoding: ResultEncoding,
        storage: Box<[StorageUse]>,
        callbacks: Box<[(Target, Signature)]>,
    },
    Array(ArrayOperation),
    Buffer(BufferMethod),
    Guard(GuardOperation),
    Task(TaskOperation),
}

impl Adapter {
    fn prepare(
        &self,
        import: &Native,
        provider_result: &Ty,
        has_host_policy: bool,
        storage: &ManagedStorage,
        packed_enums: &PackedEnums,
    ) -> Result<(NativeInvoker, ResultEncoding), NativeLinkFault> {
        match self {
            Self::Exact {
                signature,
                receiver_access,
                invoker,
                encoding,
                storage: uses,
                ..
            } if *receiver_access == import.receiver_access
                && uses.iter().all(|usage| storage.admits(usage))
                && signature.params == import.signature.params
                && &signature.result == provider_result
                && matches!(
                    invoker,
                    NativeInvoker::HostText(_) | NativeInvoker::HostHandles(_)
                ) == has_host_policy =>
            {
                Ok((invoker.clone(), *encoding))
            }
            Self::Array(operation) if !has_host_policy && import.receiver_access.is_none() => {
                let (prepared, encoding) = operation
                    .prepare(
                        &import.signature.params,
                        provider_result,
                        &import.callbacks,
                        packed_enums,
                    )
                    .ok_or(NativeLinkFault::Mismatch)?;
                let invoker = if matches!(prepared.operation, ArrayOperation::Length)
                    && import.result_adapter.is_none()
                {
                    NativeInvoker::Scalar(ScalarPrimitive::ArrayLength)
                } else if matches!(prepared.operation, ArrayOperation::Index)
                    && SlotBank::for_value(provider_result) == SlotBank::Scalar
                    && !provider_result.is_never()
                    && !matches!(provider_result.kind(), TyKind::Builtin(BuiltinType::Unit))
                    && import.result_adapter.is_none()
                {
                    NativeInvoker::Scalar(ScalarPrimitive::Read(prepared.storage.logical()))
                } else {
                    NativeInvoker::Array(prepared)
                };
                Ok((invoker, encoding))
            }
            Self::Buffer(operation)
                if storage.has_buffer()
                    && !has_host_policy
                    && import.receiver_access.is_none()
                    && import.callbacks.is_empty()
                    && import.result_adapter.is_none() =>
            {
                let prepared = PreparedBuffer::new(*operation, import, packed_enums)
                    .ok_or(NativeLinkFault::Mismatch)?;
                let encoding = if provider_result.is_never() {
                    ResultEncoding::Never
                } else {
                    ResultEncoding::Direct
                };
                Ok((NativeInvoker::Buffer(prepared), encoding))
            }
            Self::Guard(operation)
                if !has_host_policy
                    && import.receiver_access.is_none()
                    && import.result_adapter.is_none()
                    && import.callbacks.is_empty()
                    && operation.matches(import) =>
            {
                Ok((NativeInvoker::Guard(*operation), ResultEncoding::Direct))
            }
            Self::Task(operation)
                if !has_host_policy
                    && import.receiver_access.is_none()
                    && import.result_adapter.is_none()
                    && import.callbacks.is_empty() =>
            {
                Ok((
                    NativeInvoker::Task(
                        operation
                            .prepare(&import.signature)
                            .ok_or(NativeLinkFault::Mismatch)?,
                    ),
                    ResultEncoding::Direct,
                ))
            }
            _ => Err(NativeLinkFault::Mismatch),
        }
    }
}

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum NativeLinkFault {
    #[error("native application is not installed")]
    Missing,

    #[error("installed native binding or typed adapter signature does not match")]
    Mismatch,

    #[error("native application is already installed")]
    Duplicate,

    #[error("native application uses an unsupported operation or carrier")]
    Unsupported,

    #[error(transparent)]
    Storage(#[from] NativeStorageFault),
}

impl NativeBindings {
    pub(crate) fn is_empty(&self) -> bool {
        self.providers.is_empty() && self.storage.is_empty() && self.dtos.is_empty()
    }

    pub(crate) fn contains_declaration(&self, id: &DefinitionId) -> bool {
        self.providers.contains_key(id)
    }

    /// SDK provider assembly installs all opaque owners before callbacks.
    /// The linker checks the same payloads against each requested application.
    pub(crate) fn admits_payloads(&self, operation: &Operation) -> bool {
        matches!(&operation.0, Adapter::Exact { storage, .. }
            if storage.iter().all(|usage| self.storage.admits(usage)))
    }

    pub(crate) fn bind_operation<A>(
        &mut self,
        authorized: NativeDeclaration,
        operation: impl IntoOperation<A>,
    ) -> Result<(), NativeLinkFault> {
        let Operation(adapter) = operation.into_operation();
        match &adapter {
            // Only a typed thunk can attest to an uninhabited Rust output.
            Adapter::Exact {
                signature,
                invoker: NativeInvoker::Bound(_),
                encoding,
                ..
            } if signature.result.is_never() || matches!(encoding, ResultEncoding::Never) => {
                return Err(NativeLinkFault::Unsupported);
            }
            // Only the sealed Alloc installation enables the linker's Guard
            // layout and Buffer element checks. Its storage is installed first.
            Adapter::Guard(_) | Adapter::Buffer(_) if !self.storage.has_buffer() => {
                return Err(NativeStorageFault::Missing.into());
            }
            Adapter::Buffer(method)
                if BufferMethod::for_id(&authorized.declaration) != Some(*method) =>
            {
                return Err(NativeLinkFault::Mismatch);
            }
            _ => {}
        }
        self.insert(authorized, adapter)
    }

    pub(crate) fn bind_loan<N: NativeLoanFn>(
        &mut self,
        authorized: NativeDeclaration,
    ) -> Result<(), NativeLinkFault> {
        let receiver = <N::Receiver as ReceiverLoan>::ty();
        if !matches!(receiver.kind(), TyKind::NativeObject(_))
            || !<N::Receiver as ReceiverLoan>::EDGE_FREE
        {
            return Err(NativeLinkFault::Unsupported);
        }
        let mut signature = signature::<N::Args, N::Output>();
        signature.params.insert(0, receiver);
        let mut storage = typed_storage::<N::Args, N::Output>();
        storage.extend(StorageUse::managed::<<N::Receiver as ReceiverLoan>::Payload>());
        self.insert(
            authorized,
            Adapter::Exact {
                signature,
                receiver_access: Some(<N::Receiver as ReceiverLoan>::ACCESS),
                invoker: NativeInvoker::Plain(invoke_loan::<N>),
                encoding: ResultEncoding::typed::<N::Output>(),
                callbacks: Box::default(),
                storage: storage.into_boxed_slice(),
            },
        )
    }

    /// Install a synchronous String sink. Service access and mutation are confined
    /// to the Rust capture; the callback receives no runtime or Host capability.
    pub(crate) fn bind_host_text(
        &mut self,
        authorized: NativeDeclaration,
        sink: impl Fn(&str, &CancellationToken) -> Result<(), HostError> + Send + Sync + 'static,
    ) -> Result<(), NativeLinkFault> {
        let signature = signature::<(&str,), ()>();
        let function = &authorized.function;
        let policy = function
            .host_policy
            .as_ref()
            .ok_or(NativeLinkFault::Unsupported)?;
        if policy.passing != [HostPassingStyle::SharedBorrow]
            || !matches!(
                policy.effects,
                HostFunctionEffects {
                    may_allocate: false,
                    may_read_immutable_configuration: false,
                    may_suspend: false,
                    may_trap: _,
                    may_call_host_services: _,
                    may_mutate_host_state: _,
                }
            )
            || !function
                .signature
                .params
                .iter()
                .map(|param| &param.ty)
                .eq(&signature.params)
            || function.signature.return_type != signature.result
            || !function.signature.generic_params.is_empty()
            || function.method_policy.receiver_access.is_some()
            || authorized.concrete_result.is_some()
            || !authorized.callable_requirements.is_empty()
        {
            return Err(NativeLinkFault::Unsupported);
        }
        self.insert(
            authorized,
            Adapter::Exact {
                signature,
                receiver_access: None,
                invoker: NativeInvoker::HostText(Arc::new(sink)),
                encoding: ResultEncoding::Direct,
                callbacks: Box::default(),
                storage: Box::default(),
            },
        )
    }

    pub(crate) fn bind_task(
        &mut self,
        declaration: NativeDeclaration,
    ) -> Result<(), NativeLinkFault> {
        let operation = TaskOperation::for_declaration(&declaration.declaration)
            .filter(|operation| operation.authorizes(&declaration))
            .ok_or(NativeLinkFault::Mismatch)?;
        self.insert(declaration, Adapter::Task(operation))
    }

    fn insert(
        &mut self,
        authorized: NativeDeclaration,
        adapter: Adapter,
    ) -> Result<(), NativeLinkFault> {
        let CallableImplementation::Native(binding) = &authorized.function.implementation else {
            return Err(NativeLinkFault::Unsupported);
        };
        if callbacks(&adapter).len() != authorized.callable_requirements.len() {
            return Err(NativeLinkFault::Mismatch);
        }
        if let Adapter::Exact { signature, .. } = &adapter {
            // A selector identifies a declaration, not a Rust signature. Compare
            // the provider output before any checked interface conversion.
            let declared = &authorized.function.signature;
            let result = authorized
                .concrete_result
                .as_ref()
                .unwrap_or(&declared.return_type);
            if !declared.generic_params.is_empty()
                || !declared
                    .params
                    .iter()
                    .map(|param| &param.ty)
                    .eq(&signature.params)
                || result != &signature.result
            {
                return Err(NativeLinkFault::Mismatch);
            }
        }
        match self.providers.entry(binding.clone()) {
            Entry::Occupied(entry) if entry.get().authorized != authorized => {
                Err(NativeLinkFault::Mismatch)
            }
            Entry::Occupied(_) => Err(NativeLinkFault::Duplicate),
            Entry::Vacant(entry) => {
                entry.insert(Provider {
                    authorized,
                    adapter,
                });
                Ok(())
            }
        }
    }
}

fn callbacks(adapter: &Adapter) -> &[(Target, Signature)] {
    match adapter {
        Adapter::Exact { callbacks, .. } => callbacks,
        _ => &[],
    }
}

fn signature<A: Parameters, R: Output>() -> Signature {
    Signature {
        params: A::types(),
        result: R::ty(),
    }
}

fn typed_storage<A: Parameters, R: Output>() -> Vec<StorageUse> {
    let mut storage = A::storage();
    storage.extend(R::storage());
    storage
}

fn invoke<N: NativeFn>(
    mut cx: NativeCtx<'_, '_>,
    next: [usize; 2],
) -> Result<NativeOutput, NativeFault> {
    let args = <N::Args as Parameters>::decode(&mut Arguments::new(&cx, next))?;
    N::call(&mut cx, args)?.into_native_output(&mut cx)
}

fn invoke_loan<N: NativeLoanFn>(
    mut cx: NativeCtx<'_, '_>,
    next: [usize; 2],
) -> Result<NativeOutput, NativeFault> {
    let mut arguments = Arguments::new(&cx, next);
    let receiver = arguments.reference();
    let args = <N::Args as Parameters>::decode(&mut arguments)?;
    let cancel = cx.cancel();
    let loan = <N::Receiver as ReceiverLoan>::lend(&mut cx, &receiver)?;
    let output = N::call(cancel, loan, args)?;
    // The receiver loan ends before tuple conversion can allocate or collect.
    output.into_native_output(&mut cx)
}

/// Only the linked thunk may start decoding from a verified outgoing window.
pub(crate) struct Arguments<'view, 'call, 'vm> {
    cx: &'view NativeCtx<'call, 'vm>,
    bases: [usize; 2],
    next: [usize; 2],
}

impl<'view, 'call, 'vm> Arguments<'view, 'call, 'vm> {
    fn new(cx: &'view NativeCtx<'call, 'vm>, bases: [usize; 2]) -> Self {
        Self {
            cx,
            bases,
            next: bases,
        }
    }

    fn scalar<T: Scalar>(&mut self) -> Result<T, NativeFault> {
        let index = self.next[1];
        self.next[1] += 1;
        T::decode(self.cx.scalar_at(index)).ok_or(NativeFault::InvalidScalar)
    }

    fn reference<T: ?Sized>(&mut self) -> NativeRef<'call, T> {
        // The sealed tuple decoder consumes both banks in source order.
        // Record the ordinal only for references that might need the linked type.
        let index = self.next[0];
        let parameter = (index - self.bases[0]) + (self.next[1] - self.bases[1]);
        self.next[0] += 1;
        NativeRef {
            index,
            parameter,
            brand: PhantomData,
        }
    }
}

pub(super) mod carrier {
    use std::convert::Infallible;

    use kagari_types::language::binding;

    use crate::{
        api::value::{FutureRoot, Parameter as ApiParameter, ValueType},
        heap::storage::{NativeString, native::NativePayload},
    };

    #[cfg(test)]
    use super::{Script, TyKind};

    use super::host::HostPassing;
    use super::{
        Arguments, BuiltinType, Managed, ManagedOutput, MutableReceiver, NativeArray, NativeCtx,
        NativeFault, NativeOutput, NativeRef, NativeValue, PendingNative, ReferenceAccess,
        ReferenceType, Scalar, SharedReceiver, SlotBank, StorageUse, Ty,
    };

    pub(crate) trait ReceiverLoan {
        type Payload: NativePayload + ReferenceType;
        type Loan<'a>;

        const ACCESS: ReferenceAccess;
        const EDGE_FREE: bool = <Self::Payload as NativePayload>::EDGES.is_none();

        fn ty() -> Ty {
            <Self::Payload as ReferenceType>::ty()
        }

        fn lend<'a, 'call>(
            cx: &'a mut NativeCtx<'call, '_>,
            receiver: &NativeRef<'call, Managed<Self::Payload>>,
        ) -> Result<Self::Loan<'a>, NativeFault>;
    }

    impl<T: NativePayload + ReferenceType> ReceiverLoan for SharedReceiver<T> {
        type Payload = T;
        type Loan<'a> = &'a T;

        const ACCESS: ReferenceAccess = ReferenceAccess::Shared;

        fn lend<'a, 'call>(
            cx: &'a mut NativeCtx<'call, '_>,
            receiver: &NativeRef<'call, Managed<T>>,
        ) -> Result<&'a T, NativeFault> {
            cx.borrow(receiver)
        }
    }

    impl<T: NativePayload + ReferenceType> ReceiverLoan for MutableReceiver<T> {
        type Payload = T;
        type Loan<'a> = &'a mut T;

        const ACCESS: ReferenceAccess = ReferenceAccess::Mutable;

        fn lend<'a, 'call>(
            cx: &'a mut NativeCtx<'call, '_>,
            receiver: &NativeRef<'call, Managed<T>>,
        ) -> Result<&'a mut T, NativeFault> {
            cx.borrow_mut(receiver)
        }
    }

    pub(crate) trait Output: 'static {
        const BOXED_OPTION: bool;

        fn ty() -> Ty;

        fn encode(self) -> NativeOutput;

        fn storage() -> Option<StorageUse> {
            None
        }
    }

    /// Ordinary callbacks can return checked values and scalar tuples.
    /// Host capabilities require the separate Host call and loan protocol.
    pub(crate) trait NativeReturn: Output + Sized {
        fn into_native_output(
            self,
            _: &mut NativeCtx<'_, '_>,
        ) -> Result<NativeOutput, NativeFault> {
            Ok(self.encode())
        }
    }

    impl NativeReturn for Infallible {}

    impl<T: ValueType> NativeReturn for PendingNative<T> {}

    impl<T: ValueOutput> NativeReturn for T {}

    impl<T: ValueOutput> NativeReturn for Option<T> {}

    impl Output for Infallible {
        const BOXED_OPTION: bool = false;

        fn ty() -> Ty {
            Ty::builtin(BuiltinType::Never)
        }

        fn encode(self) -> NativeOutput {
            match self {}
        }
    }

    impl<T: ValueType> Output for PendingNative<T> {
        const BOXED_OPTION: bool = false;

        fn ty() -> Ty {
            <FutureRoot<T> as ApiParameter>::ty()
        }

        fn encode(self) -> NativeOutput {
            NativeOutput::Value(NativeValue::Ref(self.0))
        }
    }

    // The Option adapter accepts the existing leaf carriers without
    // allocating a Rust-side wrapper or implying nested carrier support.
    trait ValueOutput: 'static {
        fn ty() -> Ty;

        fn encode_value(self) -> NativeValue;

        fn storage() -> Option<StorageUse> {
            None
        }
    }

    impl<T: ValueOutput> Output for T {
        const BOXED_OPTION: bool = false;

        fn ty() -> Ty {
            T::ty()
        }

        fn encode(self) -> NativeOutput {
            NativeOutput::Value(self.encode_value())
        }

        fn storage() -> Option<StorageUse> {
            T::storage()
        }
    }

    impl<T: ValueOutput> Output for Option<T> {
        const BOXED_OPTION: bool = true;

        fn ty() -> Ty {
            binding::option(T::ty())
        }

        fn encode(self) -> NativeOutput {
            NativeOutput::Option(self.map(T::encode_value))
        }

        fn storage() -> Option<StorageUse> {
            T::storage()
        }
    }

    impl<T: Scalar> ValueOutput for T {
        fn ty() -> Ty {
            Ty::builtin(T::TYPE)
        }

        fn encode_value(self) -> NativeValue {
            NativeValue::Scalar(Scalar::encode(self))
        }
    }

    impl ValueOutput for NativeString {
        fn ty() -> Ty {
            Ty::builtin(BuiltinType::String)
        }

        fn encode_value(self) -> NativeValue {
            NativeValue::FlatString(self)
        }
    }

    impl ValueOutput for String {
        fn ty() -> Ty {
            Ty::builtin(BuiltinType::String)
        }

        fn encode_value(self) -> NativeValue {
            NativeValue::String(self)
        }
    }

    impl<T: ReferenceType> ValueOutput for ManagedOutput<T> {
        fn ty() -> Ty {
            T::ty()
        }

        fn encode_value(self) -> NativeValue {
            NativeValue::Managed(self.0)
        }

        fn storage() -> Option<StorageUse> {
            StorageUse::managed::<T>()
        }
    }

    pub(crate) trait Parameter {
        type Decoded<'a>;

        fn ty() -> Ty;

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault>;

        fn storage() -> Option<StorageUse> {
            None
        }

        fn host_passing() -> HostPassing {
            HostPassing::Owned
        }
    }

    impl<T: Scalar> Parameter for T {
        type Decoded<'a> = T;

        fn ty() -> Ty {
            Ty::builtin(T::TYPE)
        }

        fn decode(args: &mut Arguments<'_, '_, '_>) -> Result<Self, NativeFault> {
            args.scalar()
        }
    }

    impl Parameter for &str {
        type Decoded<'a> = NativeRef<'a, str>;

        fn ty() -> Ty {
            Ty::builtin(BuiltinType::String)
        }

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault> {
            Ok(args.reference())
        }
    }

    impl<T: Scalar> Parameter for NativeArray<T> {
        type Decoded<'a> = NativeRef<'a, Self>;

        fn ty() -> Ty {
            <Self as ReferenceType>::ty()
        }

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault> {
            Ok(args.reference())
        }
    }

    impl<T: ReferenceType> Parameter for Managed<T> {
        type Decoded<'a> = NativeRef<'a, Self>;

        fn ty() -> Ty {
            let ty = T::ty();
            assert_eq!(
                SlotBank::for_value(&ty),
                SlotBank::Ref,
                "managed Native reference type"
            );
            ty
        }

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault> {
            Ok(args.reference())
        }

        fn storage() -> Option<StorageUse> {
            StorageUse::managed::<T>()
        }
    }

    #[cfg(test)]
    impl<A: Parameters + 'static, R: Output> Parameter for Script<A, R> {
        type Decoded<'a> = NativeRef<'a, Self>;

        fn ty() -> Ty {
            Ty::new(TyKind::Function {
                params: A::types(),
                result: Box::new(R::ty()),
            })
        }

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault> {
            Ok(args.reference())
        }
    }

    pub(crate) trait Parameters: Sized {
        type Decoded<'a>;

        fn types() -> Vec<Ty>;

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault>;

        fn storage() -> Vec<StorageUse> {
            Vec::new()
        }

        fn host_passing() -> Vec<HostPassing> {
            Vec::new()
        }
    }

    impl Parameters for () {
        type Decoded<'a> = ();

        fn types() -> Vec<Ty> {
            Vec::new()
        }

        fn decode(_args: &mut Arguments<'_, '_, '_>) -> Result<(), NativeFault> {
            Ok(())
        }
    }

    pub(crate) trait NominalArguments {
        fn types() -> Vec<Ty>;
    }

    trait NominalArgument {
        fn argument_type() -> Ty;
    }

    impl<T: Parameter> NominalArgument for T {
        fn argument_type() -> Ty {
            T::ty()
        }
    }

    // Never describes a type argument without occupying a Native value slot.
    impl NominalArgument for Infallible {
        fn argument_type() -> Ty {
            Ty::builtin(BuiltinType::Never)
        }
    }

    impl NominalArguments for () {
        fn types() -> Vec<Ty> {
            vec![]
        }
    }

    macro_rules! nominal_arguments {
        ($($param:ident),+ $(,)?) => {
            impl<$($param: NominalArgument),+> NominalArguments for ($($param,)+) {
                fn types() -> Vec<Ty> {
                    vec![$($param::argument_type()),+]
                }
            }
        };
    }

    nominal_arguments!(A);
    nominal_arguments!(A, B);
    nominal_arguments!(A, B, C);
    nominal_arguments!(A, B, C, D);

    macro_rules! parameters {
        ($last:literal, $prepare:ident; $($idx:literal $param:ident $kind:ident $arg:ident),+) => {
            impl<$($param: Parameter),+> Parameters for ($($param,)+) {
                type Decoded<'a> = ($($param::Decoded<'a>,)+);

                fn types() -> Vec<Ty> {
                    vec![$($param::ty()),+]
                }

                fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault> {
                    Ok(($($param::decode(args)?,)+))
                }

                fn storage() -> Vec<StorageUse> {
                    [$($param::storage()),+].into_iter().flatten().collect()
                }

                fn host_passing() -> Vec<HostPassing> {
                    vec![$($param::host_passing()),+]
                }
            }
        };
    }

    call_arities!(parameters);
}
