//! Typed Native adapters and link-time matching against checked imports.

pub(crate) mod host;
pub(crate) mod storage;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::program::SlotBank;
use kagari_exec::{
    declarations::{
        NativeDeclaration,
        callable::CallableImplementation,
        host::{HostFunctionEffects, HostPassingStyle},
        reference::ReferenceAccess,
    },
    native_import::NativeImport,
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::{
    any::TypeId,
    collections::{HashMap, hash_map::Entry},
    convert::Infallible,
    fmt,
    marker::PhantomData,
    sync::Arc,
};
use thiserror::Error;

use crate::{
    code::{ClosureTarget, aggregate::NativeOptionLayout, interfaces::ViewId},
    heap::{GcError, roots::Root},
    host::HostError,
    host::HostHandle,
    native::{bundled::collections::Shape, managed::ManagedType},
    scalar::Scalar,
    vm::{
        ExecutionError, Fault, TypedRoot,
        dto::{
            schema::DtoSchemas,
            types::{Codec, Dto, DtoReference},
        },
        native::NativeCtx,
    },
};

use self::{
    carrier::{NominalArguments, Output, Parameters, ReceiverLoan},
    host::HostAdapter,
    storage::{ManagedStorage, NativeStorageFault, StorageUse},
};
use super::{
    array::{ArrayOperation, PreparedArray},
    collection::{CollectionDebug, PreparedCollection},
    generic::{GenericAdapter, GenericNativeFn, PreparedGenericCall},
    reduction::{PreparedReduction, Reduction},
    task::{PreparedTaskOperation, TaskOperation},
};

/// A typed Native adapter failed before producing a script value.
#[derive(Debug, Error)]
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
    type Output: Output;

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
    type Output: Output;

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
    Value(NativeValue),
    Option(Option<NativeValue>),
    Host(HostHandle),
    HostTuple(Box<[NativeOutput]>),
    ScalarResult(Result<u64, u16>),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ResultEncoding {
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
    Ref(Root),
}

type NativeThunk = fn(NativeCtx<'_, '_>, [usize; 2]) -> Result<NativeOutput, NativeFault>;
pub(crate) type BoundThunk =
    dyn Fn(NativeCtx<'_, '_>, [usize; 2]) -> Result<NativeOutput, NativeFault> + Send + Sync;

type HostTextSink = dyn Fn(&str, &CancellationToken) -> Result<(), HostError> + Send + Sync;

#[derive(Clone)]
pub(crate) enum NativeInvoker {
    Plain(NativeThunk),
    Bound(Arc<BoundThunk>),
    Generic(Arc<PreparedGenericCall>),
    HostText(Arc<HostTextSink>),
    HostHandles(HostAdapter),
    Array(PreparedArray),
    StringLength,
    Collection(PreparedCollection),
    CollectionDebug(ViewId),
    Reduction(PreparedReduction),
    Task(PreparedTaskOperation),
}

impl fmt::Debug for NativeInvoker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Plain(_) => "Plain",
            Self::Bound(_) => "Bound",
            Self::Generic(_) => "Generic",
            Self::HostText(_) => "HostText",
            Self::HostHandles(_) => "HostHandles",
            Self::Array(_) => "Array",
            Self::StringLength => "StringLength",
            Self::Collection(_) => "Collection",
            Self::CollectionDebug(_) => "CollectionDebug",
            Self::Reduction(_) => "Reduction",
            Self::Task(_) => "Task",
        })
    }
}

impl NativeInvoker {
    pub(crate) fn invoke(
        &self,
        cx: NativeCtx<'_, '_>,
        next: [usize; 2],
    ) -> Result<NativeOutput, NativeFault> {
        match self {
            Self::Plain(invoke) => invoke(cx, next),
            Self::HostHandles(adapter) => adapter.invoke(cx, next),
            Self::Bound(invoke) => invoke(cx, next),
            Self::Generic(_) => unreachable!("generic invocation requires scoped materialization"),
            Self::Array(array) => cx.array_operation(*array, next),
            Self::StringLength => cx
                .string_at(next[0])
                .map(|text| Output::encode(text.len() as u64)),
            Self::Collection(collection) => cx.collection_equality(*collection, next[0]),
            Self::CollectionDebug(view) => cx.collection_debug(*view, next[0]),
            Self::Reduction(reduction) => cx.reduce(*reduction, next),
            Self::Task(operation) => cx.task_operation(operation, next[0]),
            Self::HostText(sink) => {
                let text = Arguments { cx: &cx, next }.reference();
                sink(cx.string(&text)?, cx.cancel())?;
                Ok(Output::encode(()))
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum PreparedCallback {
    Script(ClosureTarget),
    Native(u32),
}

#[derive(Debug)]
pub(crate) struct PreparedNativeCall {
    pub(crate) invoker: NativeInvoker,
    pub(crate) selected: Box<[PreparedCallback]>,
    pub(crate) signature: Signature,
    pub(crate) argument_counts: [usize; 2],
    pub(crate) result: PreparedNativeResult,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum PreparedNativeResult {
    Never,
    Unit,
    Scalar,
    Host,
    Ref {
        encoding: PreparedRefResult,
        vtable: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum PreparedRefResult {
    Direct,
    Option(NativeOptionLayout),
    ScalarResult { error_variants: usize },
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

    pub(crate) fn new(root: TypedRoot) -> Option<Self>
    where
        T: ReferenceType,
    {
        (root.ty() == &T::ty()).then_some(Self(root, PhantomData))
    }
}

/// A concrete script function parameter, not an implicit trait-operation witness.
#[cfg(test)]
pub(crate) struct Script<A, R>(PhantomData<fn(A) -> R>);

/// A coordinate minted by the exact adapter decoder and branded to this call.
/// It neither lends the bank nor retains the referenced object on its own.
pub struct NativeRef<'call, T: ?Sized> {
    index: usize,
    brand: PhantomData<fn(&'call T) -> &'call T>,
}

impl<T: ?Sized> NativeRef<'_, T> {
    pub(crate) fn index(&self) -> usize {
        self.index
    }
}

#[derive(Default, Debug)]
pub(crate) struct NativeBindings {
    providers: HashMap<DefinitionId, Provider>,
    storage: ManagedStorage,
    pub(crate) dtos: DtoSchemas,
}

#[derive(Debug)]
struct Provider {
    authorized: NativeDeclaration,
    adapters: Vec<Adapter>,
}

#[derive(Debug)]
enum Adapter {
    Exact {
        signature: Signature,
        receiver_access: Option<ReferenceAccess>,
        invoker: NativeInvoker,
        encoding: ResultEncoding,
        storage: Box<[StorageUse]>,
    },
    Generic(GenericAdapter),
    Array(ArrayOperation),
    Collection(Shape),
    CollectionDebug(CollectionDebug),
    Reduction(Reduction),
    Task(TaskOperation),
}

pub(crate) enum LinkedAdapter<'a> {
    Ready(NativeInvoker, ResultEncoding),
    Collection(Shape),
    CollectionDebug(&'a NominalTy),
}

impl Adapter {
    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Exact {
                    signature,
                    receiver_access,
                    ..
                },
                Self::Exact {
                    signature: other,
                    receiver_access: access,
                    ..
                },
            ) => signature == other && receiver_access == access,
            _ => true,
        }
    }

    fn prepare<'a>(
        &self,
        import: &'a NativeImport,
        has_host_policy: bool,
        storage: &ManagedStorage,
        option_layout: &impl Fn(&Ty) -> Result<NativeOptionLayout, NativeLinkFault>,
    ) -> Option<LinkedAdapter<'a>> {
        if let Self::Collection(shape) = self {
            return (!has_host_policy
                && import.receiver_access.is_none()
                && import.result_adapter.is_none())
            .then_some(LinkedAdapter::Collection(*shape));
        }
        if let Self::CollectionDebug(preview) = self {
            return if !has_host_policy {
                preview.prepare(import).map(LinkedAdapter::CollectionDebug)
            } else {
                None
            };
        }
        let provider_result = import
            .result_adapter
            .as_ref()
            .map_or(&import.signature.result, |adapter| &adapter.receiver);
        let (invoker, encoding) = match self {
            Self::Exact {
                signature,
                receiver_access,
                invoker,
                encoding,
                storage: uses,
            } if *receiver_access == import.receiver_access
                && uses.iter().all(|usage| storage.admits(usage))
                && signature.params == import.signature.params
                && &signature.result == provider_result
                && matches!(
                    invoker,
                    NativeInvoker::HostText(_) | NativeInvoker::HostHandles(_)
                ) == has_host_policy =>
            {
                Some((invoker.clone(), *encoding))
            }
            Self::Generic(adapter) if !has_host_policy => {
                let (prepared, encoding) = adapter.prepare(import, storage)?;
                Some((NativeInvoker::Generic(Arc::new(prepared)), encoding))
            }
            Self::Array(operation) if !has_host_policy && import.receiver_access.is_none() => {
                Some((
                    NativeInvoker::Array(operation.prepare(
                        &import.signature.params,
                        provider_result,
                        &import.callables,
                    )?),
                    ResultEncoding::Direct,
                ))
            }
            Self::Task(operation)
                if !has_host_policy
                    && import.receiver_access.is_none()
                    && import.result_adapter.is_none()
                    && import.callables.is_empty() =>
            {
                Some((
                    NativeInvoker::Task(operation.prepare(&import.signature)?),
                    ResultEncoding::Direct,
                ))
            }
            Self::Reduction(reduction) if !has_host_policy && import.receiver_access.is_none() => {
                Some((
                    NativeInvoker::Reduction(reduction.prepare(
                        &import.signature.params,
                        provider_result,
                        &import.callables,
                        option_layout,
                    )?),
                    ResultEncoding::Direct,
                ))
            }
            _ => None,
        }?;
        Some(LinkedAdapter::Ready(invoker, encoding))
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

    /// Install a typed adapter under the host's authored declaration. Additional
    /// concrete Rust signatures for that same template share its authorization.
    pub(crate) fn bind<N: NativeFn>(
        &mut self,
        authorized: NativeDeclaration,
    ) -> Result<(), NativeLinkFault> {
        self.insert(
            authorized,
            Adapter::Exact {
                signature: signature::<N::Args, N::Output>(),
                receiver_access: None,
                invoker: NativeInvoker::Plain(invoke::<N>),
                encoding: ResultEncoding::typed::<N::Output>(),
                storage: typed_storage::<N::Args, N::Output>().into_boxed_slice(),
            },
        )
    }

    pub(crate) fn bind_generic<N: GenericNativeFn>(
        &mut self,
        authorized: NativeDeclaration,
    ) -> Result<(), NativeLinkFault> {
        let adapter = GenericAdapter::new::<N>(&authorized)?;
        self.insert(authorized, Adapter::Generic(adapter))
    }

    pub(crate) fn has_generic_calls(&self) -> bool {
        self.providers.values().any(|provider| {
            provider
                .adapters
                .iter()
                .any(|adapter| matches!(adapter, Adapter::Generic(_)))
        })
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
                storage: Box::default(),
            },
        )
    }

    pub(crate) fn bind_owned(
        &mut self,
        authorized: NativeDeclaration,
        signature: Signature,
        invoke: Arc<BoundThunk>,
        encoding: ResultEncoding,
    ) -> Result<(), NativeLinkFault> {
        // Only the typed adapter can attest to an uninhabited Rust output.
        if signature.result.is_never() || matches!(encoding, ResultEncoding::Never) {
            return Err(NativeLinkFault::Unsupported);
        }
        self.insert(
            authorized,
            Adapter::Exact {
                signature,
                receiver_access: None,
                invoker: NativeInvoker::Bound(invoke),
                encoding,
                storage: Box::default(),
            },
        )
    }

    pub(crate) fn bind_array(
        &mut self,
        authorized: NativeDeclaration,
        operation: ArrayOperation,
    ) -> Result<(), NativeLinkFault> {
        self.insert(authorized, Adapter::Array(operation))
    }

    pub(crate) fn bind_string_length(
        &mut self,
        authorized: NativeDeclaration,
    ) -> Result<(), NativeLinkFault> {
        self.insert(
            authorized,
            Adapter::Exact {
                signature: signature::<(&str,), u64>(),
                receiver_access: None,
                invoker: NativeInvoker::StringLength,
                encoding: ResultEncoding::Direct,
                storage: Box::default(),
            },
        )
    }

    pub(crate) fn bind_collection(
        &mut self,
        authorized: NativeDeclaration,
        shape: Shape,
    ) -> Result<(), NativeLinkFault> {
        self.insert(authorized, Adapter::Collection(shape))
    }

    pub(crate) fn bind_collection_debug(
        &mut self,
        authorized: NativeDeclaration,
        preview: CollectionDebug,
    ) -> Result<(), NativeLinkFault> {
        if !preview.authorizes(&authorized) {
            return Err(NativeLinkFault::Mismatch);
        }
        self.insert(authorized, Adapter::CollectionDebug(preview))
    }

    pub(crate) fn bind_reduction(
        &mut self,
        authorized: NativeDeclaration,
        reduction: Reduction,
    ) -> Result<(), NativeLinkFault> {
        self.insert(authorized, Adapter::Reduction(reduction))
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
        if !matches!(
            authorized.function.implementation,
            CallableImplementation::Native(_)
        ) {
            return Err(NativeLinkFault::Unsupported);
        }
        match self.providers.entry(authorized.declaration.clone()) {
            Entry::Occupied(mut entry) => {
                let provider = entry.get_mut();
                if provider.authorized != authorized {
                    return Err(NativeLinkFault::Mismatch);
                }
                if provider.adapters.iter().any(|old| old.overlaps(&adapter)) {
                    return Err(NativeLinkFault::Duplicate);
                }
                provider.adapters.push(adapter);
            }
            Entry::Vacant(entry) => {
                entry.insert(Provider {
                    authorized,
                    adapters: vec![adapter],
                });
            }
        }
        Ok(())
    }

    pub(crate) fn link<'a>(
        bindings: Option<&Self>,
        import: &'a NativeImport,
        authored: &NativeDeclaration,
        storage: &ManagedStorage,
        option_layout: impl Fn(&Ty) -> Result<NativeOptionLayout, NativeLinkFault>,
    ) -> Result<LinkedAdapter<'a>, NativeLinkFault> {
        let provider = bindings
            .and_then(|bindings| bindings.providers.get(&authored.declaration))
            .ok_or(NativeLinkFault::Missing)?;
        // A verified artifact proves its own substitutions and selections, not
        // that its declaration is the one this host installed. Compare the
        // whole template here, including bounds and ordered callable identities.
        if provider.authorized != *authored
            || !matches!(&authored.function.implementation, CallableImplementation::Native(binding) if binding == &import.binding)
        {
            return Err(NativeLinkFault::Mismatch);
        }
        provider
            .adapters
            .iter()
            .find_map(|adapter| {
                adapter.prepare(
                    import,
                    authored.function.host_policy.is_some(),
                    storage,
                    &option_layout,
                )
            })
            .ok_or(NativeLinkFault::Mismatch)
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
    let args = <N::Args as Parameters>::decode(&mut Arguments { cx: &cx, next })?;
    N::call(&mut cx, args).map(Output::encode)
}

fn invoke_loan<N: NativeLoanFn>(
    mut cx: NativeCtx<'_, '_>,
    next: [usize; 2],
) -> Result<NativeOutput, NativeFault> {
    let mut arguments = Arguments { cx: &cx, next };
    let receiver = arguments.reference();
    let args = <N::Args as Parameters>::decode(&mut arguments)?;
    let cancel = cx.cancel();
    let loan = <N::Receiver as ReceiverLoan>::lend(&mut cx, &receiver)?;
    let output = N::call(cancel, loan, args)?;
    Ok(output.encode())
}

/// Only the linked thunk may start decoding from a verified outgoing window.
pub(crate) struct Arguments<'view, 'call, 'vm> {
    cx: &'view NativeCtx<'call, 'vm>,
    next: [usize; 2],
}

impl<'call> Arguments<'_, 'call, '_> {
    fn scalar<T: Scalar>(&mut self) -> Result<T, NativeFault> {
        let index = self.next[1];
        self.next[1] += 1;
        T::decode(self.cx.scalar_at(index)).ok_or(NativeFault::InvalidScalar)
    }

    fn reference<T: ?Sized>(&mut self) -> NativeRef<'call, T> {
        let index = self.next[0];
        self.next[0] += 1;
        NativeRef {
            index,
            brand: PhantomData,
        }
    }
}

mod carrier {
    use std::convert::Infallible;

    use kagari_types::language::binding;

    use crate::{
        api::value::{FutureRoot, Parameter as ApiParameter, ValueType},
        heap::storage::native::NativePayload,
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

    // The boxed Option adapter accepts the existing leaf carriers without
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
            NativeValue::Ref(self.0.root)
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

    macro_rules! parameters {
        ($($param:ident),+ $(,)?) => {
            impl<$($param: NominalArgument),+> NominalArguments for ($($param,)+) {
                fn types() -> Vec<Ty> {
                    vec![$($param::argument_type()),+]
                }
            }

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

    parameters!(A);
    parameters!(A, B);
    parameters!(A, B, C);
    parameters!(A, B, C, D);
}
