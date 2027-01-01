//! Infer a closure's checked signature and prepare one reusable bound thunk.
//! Decode owned values before lending strings or arrays. All loans end
//! before output conversion can allocate or reenter.
mod asynchronous;
mod plain;
mod projection;
mod slices;

use std::{any::TypeId, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::declarations::{host::HostPassingStyle, reference::ReferenceAccess};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};

use crate::{
    api::{
        runtime::conversion::{CallParameters, CallResult, callback_type},
        value::CallbackRoot,
    },
    heap::storage::native::MethodStrings,
    host::HostType,
    native::{
        managed::NativeIdentity,
        payload::NativeData,
        provider::{
            Callback, Context, ContextUses, HostInputs, IntoCallback, Method, ProviderIndex,
        },
        shared::{self, SharedType},
    },
    scalar::Scalar,
    vm::{
        Fault,
        conversion::{
            ConversionValue,
            derive::RecordDefinition,
            element::Types,
            named::{RegisteredCodec, decode_registered, encode_registered},
            types::{Decode, Encode, Reference, reference},
        },
        native::{InputWindow, NativeCtx},
    },
};

use super::{
    Adapter, BoundThunk, Managed, ManagedOutput, NativeFault, NativeInvoker, NativeOutput,
    NativeRef, NativeValue, Operation, ResultEncoding, arguments::ArgumentCursor, carrier::Output,
    storage::StorageUse,
};

pub enum Value {}

pub enum Owned {}

pub enum Record {}

pub enum Text {}

pub enum Payload {}

pub enum Retained {}

pub enum Shared {}

pub enum Unique {}

pub enum SharedWithCancel {}

pub enum UniqueWithCancel {}

pub enum HostMethod {}

pub enum SnapshotMethod {}

fn callback(
    signature: Signature,
    receiver: Option<ReferenceAccess>,
    storage: Vec<StorageUse>,
    thunk: Arc<BoundThunk>,
) -> Callback {
    encoded_callback(signature, receiver, storage, ResultEncoding::Direct, thunk)
}

fn encoded_callback(
    signature: Signature,
    receiver: Option<ReferenceAccess>,
    storage: Vec<StorageUse>,
    encoding: ResultEncoding,
    thunk: Arc<BoundThunk>,
) -> Callback {
    Callback {
        signature,
        receiver,
        host: None,
        invoker: NativeInvoker::Bound(thunk),
        encoding,
        storage: storage.into_boxed_slice(),
    }
}

impl Callback {
    pub(crate) fn into_operation(self) -> Operation {
        Operation(Adapter::Exact {
            callbacks: Box::default(),
            signature: self.signature,
            receiver_access: self.receiver,
            invoker: self.invoker,
            encoding: self.encoding,
            storage: self.storage,
        })
    }
}

trait Return<K> {
    fn result(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty>;

    fn finish(self, cx: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault>;
}

impl<T: Scalar> Return<Value> for T {
    fn result(_: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn finish(self, _: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        Ok(Output::encode(self))
    }
}

impl<T: Reference + Encode + 'static> Return<Owned> for T {
    fn result(index: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty> {
        T::resolve(Types::Preparing(index, storage))
    }

    fn finish(self, cx: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        let root = reference(self.encode(&mut cx.conversion(), 0)?)?;
        Ok(NativeOutput::Value(NativeValue::Managed(root)))
    }
}

impl<T: RecordDefinition> Return<Record> for T
where
    T::Codec: RegisteredCodec<T>,
{
    fn result(resolve: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        resolve.resolve::<T>()
    }

    fn finish(self, cx: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        let root = reference(encode_registered(self, &mut cx.conversion(), 0)?)?;
        Ok(NativeOutput::Value(NativeValue::Managed(root)))
    }
}

impl<T: NativeData + NativeIdentity> Return<Payload> for ManagedOutput<T> {
    fn result(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty> {
        resolve.native::<T>(storage)
    }

    fn finish(self, _: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        Ok(NativeOutput::Value(NativeValue::Managed(self.into_root())))
    }
}

impl<K, T: Return<K>> Return<(K,)> for Result<T, NativeFault> {
    fn result(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty> {
        T::result(resolve, storage)
    }

    fn finish(self, cx: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        self?.finish(cx)
    }
}

trait StringInputs<'a> {
    fn string_at(self, index: usize) -> Result<&'a str, NativeFault>;
}

impl<'a> StringInputs<'a> for InputWindow<'a> {
    fn string_at(self, index: usize) -> Result<&'a str, NativeFault> {
        self.string_at(index)
    }
}

impl<'a> StringInputs<'a> for MethodStrings<'a> {
    fn string_at(self, index: usize) -> Result<&'a str, NativeFault> {
        Ok(self.get(index)?)
    }
}

trait Input<K> {
    const PASSING: HostPassingStyle = HostPassingStyle::Owned;

    type Staged;
    type View<'a>;

    fn ty(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty>;

    fn decode(
        cx: &mut NativeCtx<'_, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<Self::Staged, NativeFault>;

    fn view<'a>(
        strings: impl StringInputs<'a>,
        value: Self::Staged,
    ) -> Result<Self::View<'a>, NativeFault>;
}

impl<T: Scalar> Input<Value> for T {
    type Staged = T;
    type View<'a> = T;

    fn ty(_: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut ArgumentCursor) -> Result<T, NativeFault> {
        cursor.scalar(cx)
    }

    fn view<'a>(_: impl StringInputs<'a>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

impl Input<Text> for &'static str {
    const PASSING: HostPassingStyle = HostPassingStyle::SharedBorrow;

    type Staged = usize;
    type View<'a> = &'a str;

    fn ty(_: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        Some(Ty::builtin(BuiltinType::String))
    }

    fn decode(
        _: &mut NativeCtx<'_, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<usize, NativeFault> {
        Ok(cursor.next_reference())
    }

    fn view<'a>(strings: impl StringInputs<'a>, index: usize) -> Result<&'a str, NativeFault> {
        strings.string_at(index)
    }
}

impl<T: Reference + Decode + 'static> Input<Owned> for T {
    type Staged = T;
    type View<'a> = T;

    fn ty(index: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty> {
        T::resolve(Types::Preparing(index, storage))
    }

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut ArgumentCursor) -> Result<T, NativeFault> {
        let argument = cursor.reference::<Managed<T>>(cx);
        let root = cx.root_argument(&argument)?;
        Ok(T::decode(
            ConversionValue::from_root(root),
            &mut cx.conversion(),
            0,
        )?)
    }

    fn view<'a>(_: impl StringInputs<'a>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

impl<T: RecordDefinition> Input<Record> for T
where
    T::Codec: RegisteredCodec<T>,
{
    type Staged = T;
    type View<'a> = T;

    fn ty(resolve: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        resolve.resolve::<T>()
    }

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut ArgumentCursor) -> Result<T, NativeFault> {
        let argument = cursor.reference::<Managed<T>>(cx);
        let root = cx.root_argument(&argument)?;
        Ok(decode_registered(
            ConversionValue::from_root(root),
            &mut cx.conversion(),
            0,
        )?)
    }

    fn view<'a>(_: impl StringInputs<'a>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

trait ContextArg<K> {
    type Decoded<'call>;

    fn ty(resolve: &ProviderIndex, uses: &mut ContextUses) -> Option<Ty>;

    fn decode<'call>(
        cx: &mut NativeCtx<'call, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<Self::Decoded<'call>, NativeFault>;
}

impl<T: Scalar> ContextArg<Value> for T {
    type Decoded<'call> = T;

    fn ty(_: &ProviderIndex, _: &mut ContextUses) -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut ArgumentCursor) -> Result<T, NativeFault> {
        cursor.scalar(cx)
    }
}

impl ContextArg<Text> for NativeRef<'static, str> {
    type Decoded<'call> = NativeRef<'call, str>;

    fn ty(_: &ProviderIndex, _: &mut ContextUses) -> Option<Ty> {
        Some(Ty::builtin(BuiltinType::String))
    }

    fn decode<'call>(
        cx: &mut NativeCtx<'call, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<Self::Decoded<'call>, NativeFault> {
        Ok(cursor.reference(cx))
    }
}

impl<T: NativeData + NativeIdentity> ContextArg<Payload> for NativeRef<'static, Managed<T>> {
    type Decoded<'call> = NativeRef<'call, Managed<T>>;

    fn ty(resolve: &ProviderIndex, uses: &mut ContextUses) -> Option<Ty> {
        resolve.native::<T>(&mut uses.storage)
    }

    fn decode<'call>(
        cx: &mut NativeCtx<'call, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<Self::Decoded<'call>, NativeFault> {
        Ok(cursor.reference(cx))
    }
}

impl<A: CallParameters + 'static, R: CallResult> ContextArg<Retained> for CallbackRoot<A, R> {
    type Decoded<'call> = Self;

    fn ty(index: &ProviderIndex, uses: &mut ContextUses) -> Option<Ty> {
        callback_type::<A, R>(index, uses)
    }

    fn decode(
        cx: &mut NativeCtx<'_, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<Self, NativeFault> {
        let staged = cursor.reference::<Self>(cx);
        cx.root_argument(&staged).map(Self::new)
    }
}

// Infer the public carrier types at one shared call lifetime. The separate
// higher-ranked bound below is the actual invocation contract. In particular
// the context and every branded reference must have the same lifetime.
trait ContextWitness<A, R> {}

macro_rules! infer {
    ($($param:ident $kind:ident $arg:ident),*) => {

        impl<Func,R,$($param,)*> ContextWitness<($($param,)*),R> for Func
        where
            Func: Fn(&mut NativeCtx<'static, 'static>, $($param),*) -> R,
        {}

        impl<Func,R,K,$($param,$kind,)*> IntoCallback<Context, (K, $(($param,$kind),)*)> for Func
        where
            Func: ContextWitness<($($param,)*),R> + Send + Sync + 'static,
            Func: for<'call> Fn(&mut NativeCtx<'call, '_>, $($param::Decoded<'call>),*) -> R,
            R: Return<K>,
            $($param: ContextArg<$kind>,)*
        {
            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut uses = ContextUses::default();
                let signature = Signature {
                    params: vec![$($param::ty(resolve, &mut uses)?),*],
                    result: R::result(resolve, &mut uses.storage)?,
                };
                let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                    let mut cursor = ArgumentCursor::new(bases);
                    let _ = &mut cursor;
                    $(let $arg = $param::decode(&mut cx, &mut cursor)?;)*
                    self(&mut cx,$($arg),*).finish(&mut cx)
                });
                if uses.hosts.is_empty() {
                    return Some(callback(signature, None, uses.storage, thunk));
                }
                let passing = vec![HostPassingStyle::Owned; signature.params.len()];
                let inputs = HostInputs::Retained(uses.hosts);
                Some(Callback::host(signature, passing, inputs, uses.storage, thunk))
            }
        }
    };
}

macro_rules! method {
    ($access:ident $loan:ident [$($mut:tt)*] [$($cancel:ident: $token:ty)?], $($param:ident $kind:ident $arg:ident),*) => {
        impl<Func,R,K,T,$($param,$kind,)*> IntoCallback<Method, ($loan,T,K,$(($param,$kind),)*)> for Func
        where
            T: NativeData + NativeIdentity,
            Func: Fn($($token,)? &$($mut)* T, $($param),*) -> R + Send + Sync + 'static,
            Func: for<'a> Fn($($token,)? &$($mut)* T, $($param::View<'a>),*) -> R,
            R: Return<K>,
            $($param: Input<$kind>,)*
        {
            fn receiver_name(&self) -> Option<&'static str> {
                Some(<T as NativeIdentity>::NAME)
            }

            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![resolve.native::<T>(&mut storage)?, $($param::ty(resolve, &mut storage)?),*],
                    result: R::result(resolve, &mut storage)?,
                };
                let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                    let mut cursor = ArgumentCursor::new(bases);
                    let receiver = cursor.reference::<Managed<T>>(&cx);
                    $(let $arg = $param::decode(&mut cx, &mut cursor)?;)*
                    $(let $cancel = cx.cancel();)?
                    let output = cx.with_native_inputs(&receiver, |owner, strings| {
                        let _ = strings;
                        let owner: &$($mut)* T = owner;
                        Ok(self($($cancel,)? owner, $($param::view(strings, $arg)?),*))
                    })?;
                    output.finish(&mut cx)
                });
                Some(callback(signature, Some(ReferenceAccess::$access), storage, thunk))
            }
        }
    };
}

macro_rules! snapshot_method {
    ($loan:ident [$($cancel:ident: $token:ty)?], $($param:ident $kind:ident $arg:ident),*) => {
        impl<Func,R,K,T,$($param,$kind,)*> IntoCallback<Method, (SnapshotMethod,$loan,T,K,$(($param,$kind),)*)> for Func
        where
            T: SharedType,
            Func: Fn($($token,)? &T, $($param),*) -> R + Send + Sync + 'static,
            Func: for<'a> Fn($($token,)? &T, $($param::View<'a>),*) -> R,
            R: Return<K>,
            $($param: Input<$kind>,)*
        {
            fn receiver_name(&self) -> Option<&'static str> {
                Some(<T as SharedType>::NAME)
            }

            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![resolve.native::<shared::Shared<T>>(&mut storage)?, $($param::ty(resolve, &mut storage)?),*],
                    result: R::result(resolve, &mut storage)?,
                };
                let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                    let mut cursor = ArgumentCursor::new(bases);
                    let receiver = cursor.retain::<shared::Shared<T>>(&mut cx)?;
                    $(let $arg = $param::decode(&mut cx, &mut cursor)?;)*
                    $(let $cancel = cx.cancel();)?
                    let output = self($($cancel,)? receiver.as_ref(), $($param::view(cx.string_inputs(), $arg)?),*);
                    output.finish(&mut cx)
                });
                Some(callback(signature, Some(ReferenceAccess::Shared), storage, thunk))
            }
        }
    };
}

// Convenience Host methods can return owned values or checked errors, never
// an opaque payload. Explicit Host capability transfer belongs to HostFn.
trait HostResult {}

impl HostResult for Value {}

impl HostResult for Owned {}

impl HostResult for Record {}

impl<K: HostResult> HostResult for (K,) {}

macro_rules! host_method {
    ($passing:ident $loan:ident $borrow:ident [$($mut:tt)*] [$($cancel:ident: $token:ty)?], $($param:ident $kind:ident $arg:ident),*) => {
        impl<Func,R,K,T,$($param,$kind,)*> IntoCallback<Method, (HostMethod,$loan,T,K,$(($param,$kind),)*)> for Func
        where
            T: HostType,
            Func: Fn($($token,)? &$($mut)* T, $($param),*) -> R + Send + Sync + 'static,
            Func: for<'a> Fn($($token,)? &$($mut)* T, $($param::View<'a>),*) -> R,
            K: HostResult,
            R: Return<K>,
            $($param: Input<$kind>,)*
        {
            fn receiver_name(&self) -> Option<&'static str> {
                Some(<T as HostType>::NAME)
            }

            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![resolve.host::<T>()?, $($param::ty(resolve, &mut storage)?),*],
                    result: R::result(resolve, &mut storage)?,
                };
                let passing = vec![HostPassingStyle::$passing, $($param::PASSING),*];
                let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                    let mut cursor = ArgumentCursor::new(bases);
                    let receiver_index = cursor.next_reference();
                    $(let $arg = $param::decode(&mut cx, &mut cursor)?;)*
                    $(let $cancel = cx.cancel();)?
                    let (receiver, strings) = cx.host_receiver(receiver_index)?;
                    let _ = strings;
                    $(let $arg = $param::view(strings, $arg)?;)*
                    let output = receiver.$borrow::<T, _>(|owner| {
                        self($($cancel,)? owner, $($arg),*)
                    }).map_err(Fault::from)?;
                    output.finish(&mut cx)
                });
                let inputs = HostInputs::Loans { method: true, payloads: vec![(0, TypeId::of::<T>())] };
                Some(Callback::host(signature, passing, inputs, storage, thunk))
            }
        }
    };
}

macro_rules! adapters {
    ($last:literal, $prepare:ident; $($idx:literal $param:ident $kind:ident $arg:ident),*) => {
        infer!($($param $kind $arg),*);
        method!(Shared Shared [] [], $($param $kind $arg),*);
        method!(Mutable Unique [mut] [], $($param $kind $arg),*);
        method!(Shared SharedWithCancel [] [cancel: &CancellationToken], $($param $kind $arg),*);
        method!(Mutable UniqueWithCancel [mut] [cancel: &CancellationToken], $($param $kind $arg),*);
        snapshot_method!(Shared [], $($param $kind $arg),*);
        snapshot_method!(SharedWithCancel [cancel: &CancellationToken], $($param $kind $arg),*);
        host_method!(SharedBorrow Shared read [] [], $($param $kind $arg),*);
        host_method!(UniqueBorrow Unique write [mut] [], $($param $kind $arg),*);
        host_method!(SharedBorrow SharedWithCancel read [] [cancel: &CancellationToken], $($param $kind $arg),*);
        host_method!(UniqueBorrow UniqueWithCancel write [mut] [cancel: &CancellationToken], $($param $kind $arg),*);
    }
}

adapters!(0, prepare_0;);
call_arities!(adapters);
