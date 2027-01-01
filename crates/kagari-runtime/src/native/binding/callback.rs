//! Infer a closure's checked signature and prepare one reusable bound thunk.
//! Decode owned values before lending strings or arrays. All loans end
//! before output conversion can allocate or reenter.
mod asynchronous;
mod projection;
mod slices;

use std::{any::TypeId, iter, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::declarations::{host::HostPassingStyle, reference::ReferenceAccess};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};

use crate::{
    heap::storage::native::NativePayload,
    host::HostType,
    native::{
        managed::NativeIdentity,
        payload::NativeData,
        provider::{Callback, Context, IntoCallback, Method, Plain, ProviderIndex},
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

use self::slices::{AllowsReturn, PlainArg, check_aliases};
use super::{
    Adapter, Arguments, BoundThunk, Managed, ManagedOutput, NativeFault, NativeInvoker,
    NativeOutput, NativeRef, NativeValue, Operation, ResultEncoding,
    carrier::Output,
    host::HostAdapter,
    storage::{StorageType, StorageUse},
};

pub enum Value {}

pub enum Owned {}

pub enum Record {}

pub enum Text {}

pub enum Payload {}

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
    let operation = Operation(Adapter::Exact {
        callbacks: Box::default(),
        signature: signature.clone(),
        receiver_access: receiver,
        invoker: NativeInvoker::Bound(thunk),
        encoding,
        storage: storage.into_boxed_slice(),
    });
    Callback {
        signature,
        receiver,
        host: None,
        operation,
    }
}

// Register the type and its storage obligation together. A carrier can
// describe an exact declaration without having authorized its Rust storage.
fn payload_type<T: StorageType>(
    resolve: &ProviderIndex,
    storage: &mut Vec<StorageUse>,
) -> Option<Ty> {
    let ty = resolve.native::<T>()?;
    storage.push(StorageUse::resolved::<T>(&ty)?);
    Some(ty)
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
    fn result(index: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        T::resolve(Types::Preparing(index))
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
        payload_type::<T>(resolve, storage)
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

/// Preserve the original base when a subsequent reference needs its
/// parameter ordinal in a mixed scalar and reference signature.
struct Cursor {
    bases: [usize; 2],
    next: [usize; 2],
}

impl Cursor {
    fn reference<'call, T>(&mut self, cx: &NativeCtx<'call, '_>) -> NativeRef<'call, Managed<T>> {
        let mut args = Arguments {
            cx,
            bases: self.bases,
            next: self.next,
        };
        let value = args.reference();
        self.next = args.next;
        value
    }

    fn retain<T: NativePayload + Clone>(
        &mut self,
        cx: &mut NativeCtx<'_, '_>,
    ) -> Result<T, NativeFault> {
        let receiver = self.reference::<T>(cx);
        // End the tagged heap loan before argument conversion can collect
        // or reenter. The cloned handle retains the Rust snapshot independently.
        Ok(cx.borrow(&receiver)?.clone())
    }
}

trait Input<K> {
    const PASSING: HostPassingStyle = HostPassingStyle::Owned;

    type Staged;
    type View<'a>;

    fn ty(resolve: &ProviderIndex) -> Option<Ty>;

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut Cursor)
    -> Result<Self::Staged, NativeFault>;

    fn view<'a>(
        strings: InputWindow<'a>,
        value: Self::Staged,
    ) -> Result<Self::View<'a>, NativeFault>;
}

impl<T: Scalar> Input<Value> for T {
    type Staged = T;
    type View<'a> = T;

    fn ty(_: &ProviderIndex) -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut Cursor) -> Result<T, NativeFault> {
        let index = cursor.next[1];
        cursor.next[1] += 1;
        T::decode(cx.scalar_at(index)).ok_or(NativeFault::InvalidScalar)
    }

    fn view(_: InputWindow<'_>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

impl Input<Text> for &'static str {
    const PASSING: HostPassingStyle = HostPassingStyle::SharedBorrow;

    type Staged = usize;
    type View<'a> = &'a str;

    fn ty(_: &ProviderIndex) -> Option<Ty> {
        Some(Ty::builtin(BuiltinType::String))
    }

    fn decode(_: &mut NativeCtx<'_, '_>, cursor: &mut Cursor) -> Result<usize, NativeFault> {
        let index = cursor.next[0];
        cursor.next[0] += 1;
        Ok(index)
    }

    fn view(strings: InputWindow<'_>, index: usize) -> Result<&str, NativeFault> {
        strings.string_at(index)
    }
}

impl<T: Reference + Decode + 'static> Input<Owned> for T {
    type Staged = T;
    type View<'a> = T;

    fn ty(index: &ProviderIndex) -> Option<Ty> {
        T::resolve(Types::Preparing(index))
    }

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut Cursor) -> Result<T, NativeFault> {
        let argument = cursor.reference::<T>(cx);
        let root = cx.root_argument(&argument)?;
        Ok(T::decode(
            ConversionValue::from_root(root),
            &mut cx.conversion(),
            0,
        )?)
    }

    fn view(_: InputWindow<'_>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

impl<T: RecordDefinition> Input<Record> for T
where
    T::Codec: RegisteredCodec<T>,
{
    type Staged = T;
    type View<'a> = T;

    fn ty(resolve: &ProviderIndex) -> Option<Ty> {
        resolve.resolve::<T>()
    }

    fn decode(cx: &mut NativeCtx<'_, '_>, cursor: &mut Cursor) -> Result<T, NativeFault> {
        let argument = cursor.reference::<T>(cx);
        let root = cx.root_argument(&argument)?;
        Ok(decode_registered(
            ConversionValue::from_root(root),
            &mut cx.conversion(),
            0,
        )?)
    }

    fn view(_: InputWindow<'_>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

trait ContextArg<K> {
    type Decoded<'call>;

    fn ty(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty>;

    fn decode<'call>(
        args: &mut Arguments<'_, 'call, '_>,
    ) -> Result<Self::Decoded<'call>, NativeFault>;
}

impl<T: Scalar> ContextArg<Value> for T {
    type Decoded<'call> = T;

    fn ty(_: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn decode<'call>(args: &mut Arguments<'_, 'call, '_>) -> Result<T, NativeFault> {
        args.scalar()
    }
}

impl ContextArg<Text> for NativeRef<'static, str> {
    type Decoded<'call> = NativeRef<'call, str>;

    fn ty(_: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
        Some(Ty::builtin(BuiltinType::String))
    }

    fn decode<'call>(
        args: &mut Arguments<'_, 'call, '_>,
    ) -> Result<Self::Decoded<'call>, NativeFault> {
        Ok(args.reference())
    }
}

impl<T: NativeData + NativeIdentity> ContextArg<Payload> for NativeRef<'static, Managed<T>> {
    type Decoded<'call> = NativeRef<'call, Managed<T>>;

    fn ty(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty> {
        payload_type::<T>(resolve, storage)
    }

    fn decode<'call>(
        args: &mut Arguments<'_, 'call, '_>,
    ) -> Result<Self::Decoded<'call>, NativeFault> {
        Ok(args.reference())
    }
}

// Infer the public carrier types at one shared call lifetime. The separate
// higher-ranked bound below is the actual invocation contract. In particular
// the context and every branded reference must have the same lifetime.
trait ContextWitness<A, R> {}

macro_rules! infer {
    ($($param:ident $kind:ident $arg:ident),*) => {
        impl<Func,R,K,$($param,$kind,)*> IntoCallback<Plain, (K, $(($param,$kind),)*)> for Func
        where
            Func: Fn($($param),*) -> R + Send + Sync + 'static,
            Func: for<'a> Fn($($param::View<'a>),*) -> R,
            R: Return<K>,
            $($param: PlainArg<$kind>, $kind: AllowsReturn<K>,)*
        {
            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![$($param::parameter(resolve)?),*],
                    result: R::result(resolve, &mut storage)?,
                };
                let hosts: &[Option<TypeId>] = &[$($param::HOST),*];
                let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                    let mut next = Cursor { bases, next: bases };
                    let _ = &mut next;
                    $(let $arg = $param::stage(&mut cx, &mut next)?;)*
                    if const { false $(|| $param::HOST.is_some())* } {
                        cx.check_cancel()?;
                    }
                    if const { slices::needs_check(&[$($param::ACCESS),*]) } {
                        let inputs = cx.string_inputs();
                        let _ = inputs;
                        check_aliases(&[$($param::loan(inputs, &$arg)),*])?;
                    }
                    // SAFETY: staging ended and all array writers are disjoint.
                    // Each argument is projected once, in declaration order.
                    let value = if const { false $(|| $param::HOST.is_some())* } {
                        cx.with_borrowed_inputs(&[$($param::request(&$arg)),*], |inputs, views| {
                            let _ = (inputs, &views);
                            Ok(self($(unsafe { $param::project(inputs, $arg, views)? }),*))
                        })?
                    } else {
                        let inputs = cx.plain_inputs();
                        let _ = inputs;
                        self($(unsafe { $param::project(inputs, $arg, &mut iter::empty())? }),*)
                    };
                    value.finish(&mut cx)
                });
                if hosts.iter().all(Option::is_none) {
                    return Some(callback(signature, None, storage, thunk));
                }
                let payloads = hosts.iter().enumerate()
                    .filter_map(|(i, ty)| Some((i, (*ty)?)))
                    .collect();
                let operation = Operation(Adapter::Exact {
                    callbacks: Box::default(),
                    signature: signature.clone(),
                    receiver_access: None,
                    invoker: NativeInvoker::HostHandles(HostAdapter::Inferred(thunk)),
                    encoding: ResultEncoding::Direct,
                    storage: storage.into_boxed_slice(),
                });
                Some(Callback::host_function(signature, vec![$($param::PASSING),*], payloads, operation))
            }
        }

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
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![$($param::ty(resolve, &mut storage)?),*],
                    result: R::result(resolve, &mut storage)?,
                };
                Some(callback(signature,None,storage,Arc::new(move |mut cx,bases| {
                    let mut args = Arguments::new(&cx,bases);
                    let _ = &mut args;
                    $(let $arg = $param::decode(&mut args)?;)*
                    self(&mut cx,$($arg),*).finish(&mut cx)
                })))
            }
        }
    };
}

macro_rules! method {
    ($access:ident $loan:ident $borrow:ident [$($mut:tt)*] [$($cancel:ident: $token:ty)?], $($param:ident $arg:ident),*) => {
        impl<Func,R,K,T,$($param,)*> IntoCallback<Method, ($loan,T,K,$($param,)*)> for Func
        where
            T: NativeData + NativeIdentity,
            Func: Fn($($token,)? &$($mut)* T, $($param),*) -> R + Send + Sync + 'static,
            R: Return<K>,
            $($param: Scalar,)*
        {
            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![payload_type::<T>(resolve, &mut storage)?, $(Ty::builtin($param::TYPE)),*],
                    result: R::result(resolve, &mut storage)?,
                };
                Some(callback(signature,Some(ReferenceAccess::$access),storage,Arc::new(move |mut cx, bases| {
                    let mut args = Arguments::new(&cx,bases);
                    let receiver = args.reference();
                    $(let $arg = args.scalar::<$param>()?;)*
                    $(let $cancel = cx.cancel();)?
                    let output = self($($cancel,)? cx.$borrow(&receiver)?, $($arg),*);
                    output.finish(&mut cx)
                })))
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
            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![payload_type::<shared::Shared<T>>(resolve, &mut storage)?, $($param::ty(resolve)?),*],
                    result: R::result(resolve, &mut storage)?,
                };
                let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                    let mut cursor = Cursor { bases, next: bases };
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
            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                let mut storage = Vec::new();
                let signature = Signature {
                    params: vec![resolve.host::<T>()?, $($param::ty(resolve)?),*],
                    result: R::result(resolve, &mut storage)?,
                };
                let passing = vec![HostPassingStyle::$passing, $($param::PASSING),*];
                let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                    // The receiver occupies the first reference slot. Keep the
                    // original bases for exact mixed-bank parameter ordinals.
                    let mut cursor = Cursor { bases, next: [bases[0] + 1, bases[1]] };
                    let _ = &mut cursor;
                    $(let $arg = $param::decode(&mut cx, &mut cursor)?;)*
                    $(let $cancel = cx.cancel();)?
                    let (receiver, strings) = cx.host_receiver(bases[0])?;
                    let _ = strings;
                    $(let $arg = $param::view(strings, $arg)?;)*
                    let output = receiver.$borrow::<T, _>(|owner| {
                        self($($cancel,)? owner, $($arg),*)
                    }).map_err(Fault::from)?;
                    output.finish(&mut cx)
                });
                let operation = Operation(Adapter::Exact {
                    callbacks: Box::default(),
                    signature: signature.clone(),
                    receiver_access: None,
                    invoker: NativeInvoker::HostHandles(HostAdapter::Method(thunk)),
                    encoding: ResultEncoding::Direct,
                    storage: storage.into_boxed_slice(),
                });
                Some(Callback::host_method::<T>(signature, passing, operation))
            }
        }
    };
}

macro_rules! adapters {
    ($last:literal, $prepare:ident; $($idx:literal $param:ident $kind:ident $arg:ident),*) => {
        infer!($($param $kind $arg),*);
        method!(Shared Shared borrow [] [], $($param $arg),*);
        method!(Mutable Unique borrow_mut [mut] [], $($param $arg),*);
        method!(Shared SharedWithCancel borrow [] [cancel: &CancellationToken], $($param $arg),*);
        method!(Mutable UniqueWithCancel borrow_mut [mut] [cancel: &CancellationToken], $($param $arg),*);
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
