//! Typed Native adapters and link-time matching against checked imports.

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::compact::program::SlotBank;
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
    ty::{Ty, TyKind},
};
use std::{
    collections::{HashMap, hash_map::Entry},
    fmt,
    marker::PhantomData,
    sync::Arc,
};
use thiserror::Error;

use crate::{
    host::HostError,
    kernel::{
        code::{ClosureTarget, aggregate::NativeOptionLayout},
        heap::GcError,
        scalar::Scalar,
        vm::{Fault, TypedRoot, native::NativeCtx},
    },
};

use self::carrier::{Output, Parameters, ReceiverLoan};

#[derive(Debug, Error)]
pub(in crate::kernel) enum NativeFault {
    #[error("native call failed: {0}")]
    Failed(&'static str),

    #[error("native scalar argument has a noncanonical representation")]
    InvalidScalar,

    #[error(transparent)]
    Host(#[from] HostError),

    #[error(transparent)]
    Heap(#[from] GcError),

    #[error(transparent)]
    Execution(Box<Fault>),
}

impl From<Fault> for NativeFault {
    fn from(fault: Fault) -> Self {
        Self::Execution(Box::new(fault))
    }
}

pub(in crate::kernel) trait NativeFn {
    type Args: Parameters;
    type Output: Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        args: <Self::Args as Parameters>::Decoded<'call>,
    ) -> Result<Self::Output, NativeFault>;
}

/// A provider with an edge-free loan on the first script argument. Only
/// cancellation is available while the payload is lent to Rust.
pub(in crate::kernel) trait NativeLoanFn {
    type Receiver: ReceiverLoan;
    type Args: Parameters;
    type Output: Output;

    const TAG: u16;

    fn call<'call>(
        cancel: &CancellationToken,
        receiver: <Self::Receiver as ReceiverLoan>::Loan<'_>,
        args: <Self::Args as Parameters>::Decoded<'call>,
    ) -> Result<Self::Output, NativeFault>;
}

pub(in crate::kernel) struct SharedReceiver<T>(PhantomData<T>);

pub(in crate::kernel) struct MutableReceiver<T>(PhantomData<T>);

pub(in crate::kernel) enum NativeOutput {
    Value(NativeValue),
    Option(Option<NativeValue>),
}

pub(in crate::kernel) enum NativeValue {
    Scalar(u64),
    String(String),
    Ref(TypedRoot),
}

type NativeThunk = fn(NativeCtx<'_, '_>, [usize; 2]) -> Result<NativeOutput, NativeFault>;

type HostTextSink = dyn Fn(&str, &CancellationToken) -> Result<(), HostError> + Send + Sync;

#[derive(Clone)]
pub(in crate::kernel) enum NativeInvoker {
    Plain(NativeThunk),
    HostText(Arc<HostTextSink>),
}

impl fmt::Debug for NativeInvoker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Plain(_) => "Plain",
            Self::HostText(_) => "HostText",
        })
    }
}

impl NativeInvoker {
    pub(in crate::kernel) fn invoke(
        &self,
        cx: NativeCtx<'_, '_>,
        next: [usize; 2],
    ) -> Result<NativeOutput, NativeFault> {
        match self {
            Self::Plain(invoke) => invoke(cx, next),
            Self::HostText(sink) => {
                let text = Arguments { cx: &cx, next }.reference();
                sink(cx.string(&text)?, cx.cancel())?;
                Ok(Output::encode(()))
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) enum PreparedCallback {
    Script(ClosureTarget),
    Native(u32),
}

#[derive(Debug)]
pub(in crate::kernel) struct PreparedNativeCall {
    pub(in crate::kernel) invoker: NativeInvoker,
    pub(in crate::kernel) selected: Box<[PreparedCallback]>,
    pub(in crate::kernel) signature: Signature,
    pub(in crate::kernel) argument_counts: [usize; 2],
    pub(in crate::kernel) result: PreparedNativeResult,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) enum PreparedNativeResult {
    Unit,
    Scalar,
    Ref {
        option: Option<NativeOptionLayout>,
        vtable: Option<u32>,
    },
}

/// The exact script-side type of a provider's borrowed or returned reference.
pub(in crate::kernel) trait ReferenceType: 'static {
    fn ty() -> Ty;
}

pub(in crate::kernel) struct Managed<T>(PhantomData<T>);

pub(in crate::kernel) struct ManagedOutput<T>(TypedRoot, PhantomData<T>);

impl<T: ReferenceType> ManagedOutput<T> {
    pub(in crate::kernel) fn new(root: TypedRoot) -> Option<Self> {
        (root.ty() == &T::ty()).then_some(Self(root, PhantomData))
    }
}

/// A concrete script function parameter, not an implicit trait-operation witness.
pub(in crate::kernel) struct Script<A, R>(PhantomData<fn(A) -> R>);

/// A coordinate minted by the exact adapter decoder and branded to this call.
/// It neither lends the bank nor retains the referenced object on its own.
pub(in crate::kernel) struct NativeRef<'call, T: ?Sized> {
    index: usize,
    brand: PhantomData<fn(&'call T) -> &'call T>,
}

impl<T: ?Sized> NativeRef<'_, T> {
    pub(in crate::kernel) fn index(&self) -> usize {
        self.index
    }
}

#[derive(Default, Debug)]
pub(in crate::kernel) struct NativeBindings(HashMap<DefinitionId, Provider>);

#[derive(Debug)]
struct Provider {
    authorized: NativeDeclaration,
    adapters: Vec<Adapter>,
}

#[derive(Debug)]
pub(in crate::kernel) struct Adapter {
    signature: Signature,
    receiver_access: Option<ReferenceAccess>,
    pub(in crate::kernel) invoker: NativeInvoker,
    pub(in crate::kernel) boxed_option: bool,
}

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub(in crate::kernel) enum NativeLinkFault {
    #[error("native application is not installed")]
    Missing,

    #[error("installed native binding or typed adapter signature does not match")]
    Mismatch,

    #[error("native application is already installed")]
    Duplicate,

    #[error("native application uses an unsupported operation or carrier")]
    Unsupported,
}

impl NativeBindings {
    /// Install a typed adapter under the host's authored declaration. Additional
    /// concrete Rust signatures for that same template share its authorization.
    pub(in crate::kernel) fn bind<N: NativeFn>(
        &mut self,
        authorized: NativeDeclaration,
    ) -> Result<(), NativeLinkFault> {
        self.insert(
            authorized,
            Adapter {
                signature: signature::<N::Args, N::Output>(),
                receiver_access: None,
                invoker: NativeInvoker::Plain(invoke::<N>),
                boxed_option: <N::Output as Output>::BOXED_OPTION,
            },
        )
    }

    pub(in crate::kernel) fn bind_loan<N: NativeLoanFn>(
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
        self.insert(
            authorized,
            Adapter {
                signature,
                receiver_access: Some(<N::Receiver as ReceiverLoan>::ACCESS),
                invoker: NativeInvoker::Plain(invoke_loan::<N>),
                boxed_option: <N::Output as Output>::BOXED_OPTION,
            },
        )
    }

    /// Install a synchronous String sink. Service access and mutation are confined
    /// to the Rust capture; the callback receives no runtime or Host capability.
    pub(in crate::kernel) fn bind_host_text(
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
            Adapter {
                signature,
                receiver_access: None,
                invoker: NativeInvoker::HostText(Arc::new(sink)),
                boxed_option: false,
            },
        )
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
        match self.0.entry(authorized.declaration.clone()) {
            Entry::Occupied(mut entry) => {
                let provider = entry.get_mut();
                if provider.authorized != authorized {
                    return Err(NativeLinkFault::Mismatch);
                }
                if provider.adapters.iter().any(|old| {
                    old.signature == adapter.signature
                        && old.receiver_access == adapter.receiver_access
                }) {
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

    pub(in crate::kernel) fn link<'a>(
        bindings: Option<&'a Self>,
        import: &NativeImport,
        authored: &NativeDeclaration,
    ) -> Result<&'a Adapter, NativeLinkFault> {
        let provider = bindings
            .and_then(|bindings| bindings.0.get(&authored.declaration))
            .ok_or(NativeLinkFault::Missing)?;
        // A verified artifact proves its own substitutions and selections, not
        // that its declaration is the one this host installed. Compare the
        // whole template here, including bounds and ordered callable identities.
        if provider.authorized != *authored
            || !matches!(&authored.function.implementation, CallableImplementation::Native(binding) if binding == &import.binding)
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let provider_result = import
            .result_adapter
            .as_ref()
            .map_or(&import.signature.result, |adapter| &adapter.receiver);
        provider
            .adapters
            .iter()
            .find(|adapter| {
                adapter.receiver_access == import.receiver_access
                    && adapter.signature.params == import.signature.params
                    && &adapter.signature.result == provider_result
                    && matches!(adapter.invoker, NativeInvoker::HostText(_))
                        == authored.function.host_policy.is_some()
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
    let loan = <N::Receiver as ReceiverLoan>::lend(&mut cx, &receiver, N::TAG)?;
    let output = N::call(cancel, loan, args)?;
    Ok(output.encode())
}

/// Only the linked thunk may start decoding from a verified outgoing window.
pub(in crate::kernel) struct Arguments<'view, 'call, 'vm> {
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
    use kagari_types::language::binding;

    use crate::kernel::heap::storage::native::NativePayload;

    use super::{
        Arguments, BuiltinType, Managed, ManagedOutput, MutableReceiver, NativeCtx, NativeFault,
        NativeOutput, NativeRef, NativeValue, ReferenceAccess, ReferenceType, Scalar, Script,
        SharedReceiver, SlotBank, Ty, TyKind,
    };

    pub(in crate::kernel) trait ReceiverLoan {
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
            tag: u16,
        ) -> Result<Self::Loan<'a>, NativeFault>;
    }

    impl<T: NativePayload + ReferenceType> ReceiverLoan for SharedReceiver<T> {
        type Payload = T;
        type Loan<'a> = &'a T;

        const ACCESS: ReferenceAccess = ReferenceAccess::Shared;

        fn lend<'a, 'call>(
            cx: &'a mut NativeCtx<'call, '_>,
            receiver: &NativeRef<'call, Managed<T>>,
            tag: u16,
        ) -> Result<&'a T, NativeFault> {
            cx.borrow(receiver, tag)
        }
    }

    impl<T: NativePayload + ReferenceType> ReceiverLoan for MutableReceiver<T> {
        type Payload = T;
        type Loan<'a> = &'a mut T;

        const ACCESS: ReferenceAccess = ReferenceAccess::Mutable;

        fn lend<'a, 'call>(
            cx: &'a mut NativeCtx<'call, '_>,
            receiver: &NativeRef<'call, Managed<T>>,
            tag: u16,
        ) -> Result<&'a mut T, NativeFault> {
            cx.borrow_mut(receiver, tag)
        }
    }

    pub(in crate::kernel) trait Output {
        const BOXED_OPTION: bool;

        fn ty() -> Ty;

        fn encode(self) -> NativeOutput;
    }

    // The boxed Option adapter accepts the existing leaf carriers without
    // allocating a Rust-side wrapper or implying nested carrier support.
    trait ValueOutput {
        fn ty() -> Ty;

        fn encode_value(self) -> NativeValue;
    }

    impl<T: ValueOutput> Output for T {
        const BOXED_OPTION: bool = false;

        fn ty() -> Ty {
            T::ty()
        }

        fn encode(self) -> NativeOutput {
            NativeOutput::Value(self.encode_value())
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
            NativeValue::Ref(self.0)
        }
    }

    pub(in crate::kernel) trait Parameter {
        type Decoded<'a>;

        fn ty() -> Ty;

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault>;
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
    }

    impl<A: Parameters + 'static, R: Output + 'static> Parameter for Script<A, R> {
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

    pub(in crate::kernel) trait Parameters: Sized {
        type Decoded<'a>;

        fn types() -> Vec<Ty>;

        fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault>;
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

    macro_rules! parameters {
        ($($param:ident),+ $(,)?) => {
            impl<$($param: Parameter),+> Parameters for ($($param,)+) {
                type Decoded<'a> = ($($param::Decoded<'a>,)+);

                fn types() -> Vec<Ty> {
                    vec![$($param::ty()),+]
                }

                fn decode<'a>(args: &mut Arguments<'_, 'a, '_>) -> Result<Self::Decoded<'a>, NativeFault> {
                    Ok(($($param::decode(args)?,)+))
                }
            }
        };
    }

    parameters!(A);
    parameters!(A, B);
    parameters!(A, B, C);
    parameters!(A, B, C, D);
}
