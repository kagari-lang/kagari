//! Infer a closure's checked signature and prepare one reusable bound thunk.
//! Materialize owned values before borrowing any strings. A second, read-only
//! pass lends those views just for the closure; output allocation happens last.
use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::declarations::reference::ReferenceAccess;
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};

use crate::{
    native::{
        managed::ManagedType,
        payload::NativeData,
        provider::{Callback, Context, DtoIndex, IntoCallback, Method, Plain},
    },
    scalar::Scalar,
    vm::{
        dto::{
            DtoValue,
            derive::DtoDefinition,
            named::{RegisteredCodec, decode_registered, encode_registered},
            types::{Codec, DtoDecode, DtoEncode, DtoReference, reference},
        },
        native::NativeCtx,
    },
};

use super::{
    Adapter, Arguments, BoundThunk, Managed, ManagedOutput, NativeFault, NativeInvoker,
    NativeOutput, NativeRef, NativeValue, Operation, ReferenceType, ResultEncoding,
    carrier::{Output, Parameter},
    storage::StorageUse,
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

fn callback(
    signature: Signature,
    receiver: Option<ReferenceAccess>,
    storage: Vec<StorageUse>,
    thunk: Arc<BoundThunk>,
) -> Callback {
    let operation = Operation(Adapter::Exact {
        signature: signature.clone(),
        receiver_access: receiver,
        invoker: NativeInvoker::Bound(thunk),
        encoding: ResultEncoding::Direct,
        storage: storage.into_boxed_slice(),
    });
    Callback {
        signature,
        receiver,
        operation,
    }
}

trait Return<K> {
    fn result(resolve: &DtoIndex) -> Option<Ty>;

    fn storage() -> Option<StorageUse> {
        None
    }

    fn finish(self, cx: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault>;
}

impl<T: Scalar> Return<Value> for T {
    fn result(_: &DtoIndex) -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn finish(self, _: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        Ok(Output::encode(self))
    }
}

impl<T: DtoReference + DtoEncode> Return<Owned> for T {
    fn result(_: &DtoIndex) -> Option<Ty> {
        Some(<T as Codec>::ty())
    }

    fn finish(self, cx: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        Ok(Output::encode(cx.encode_dto(self)?))
    }
}

impl<T: DtoDefinition> Return<Record> for T
where
    T::Codec: RegisteredCodec<T>,
{
    fn result(resolve: &DtoIndex) -> Option<Ty> {
        resolve.resolve::<T>()
    }

    fn finish(self, cx: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        let root = reference(encode_registered(self, &mut cx.conversion(), 0)?)?;
        Ok(NativeOutput::Value(NativeValue::Managed(root)))
    }
}

impl<T: NativeData + ManagedType> Return<Payload> for ManagedOutput<T> {
    fn result(_: &DtoIndex) -> Option<Ty> {
        Some(T::ty())
    }

    fn storage() -> Option<StorageUse> {
        StorageUse::managed::<T>()
    }

    fn finish(self, _: &mut NativeCtx<'_, '_>) -> Result<NativeOutput, NativeFault> {
        Ok(Output::encode(self))
    }
}

impl<K, T: Return<K>> Return<(K,)> for Result<T, NativeFault> {
    fn result(resolve: &DtoIndex) -> Option<Ty> {
        T::result(resolve)
    }

    fn storage() -> Option<StorageUse> {
        T::storage()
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
}

trait Input<K> {
    type Staged<'call>;
    type View<'a>;

    fn ty(resolve: &DtoIndex) -> Option<Ty>;

    fn decode<'call>(
        cx: &mut NativeCtx<'call, '_>,
        cursor: &mut Cursor,
    ) -> Result<Self::Staged<'call>, NativeFault>;

    fn view<'a, 'call>(
        cx: &'a NativeCtx<'call, '_>,
        value: Self::Staged<'call>,
    ) -> Result<Self::View<'a>, NativeFault>;
}

impl<T: Scalar> Input<Value> for T {
    type Staged<'call> = T;
    type View<'a> = T;

    fn ty(_: &DtoIndex) -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn decode<'call>(cx: &mut NativeCtx<'call, '_>, cursor: &mut Cursor) -> Result<T, NativeFault> {
        let index = cursor.next[1];
        cursor.next[1] += 1;
        T::decode(cx.scalar_at(index)).ok_or(NativeFault::InvalidScalar)
    }

    fn view<'a, 'call>(_: &'a NativeCtx<'call, '_>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

impl Input<Text> for &'static str {
    type Staged<'call> = usize;
    type View<'a> = &'a str;

    fn ty(_: &DtoIndex) -> Option<Ty> {
        Some(Ty::builtin(BuiltinType::String))
    }

    fn decode<'call>(
        _: &mut NativeCtx<'call, '_>,
        cursor: &mut Cursor,
    ) -> Result<usize, NativeFault> {
        let index = cursor.next[0];
        cursor.next[0] += 1;
        Ok(index)
    }

    fn view<'a, 'call>(cx: &'a NativeCtx<'call, '_>, index: usize) -> Result<&'a str, NativeFault> {
        cx.string_at(index)
    }
}

impl<T: DtoReference + DtoDecode> Input<Owned> for T {
    type Staged<'call> = T;
    type View<'a> = T;

    fn ty(_: &DtoIndex) -> Option<Ty> {
        Some(<T as Codec>::ty())
    }

    fn decode<'call>(cx: &mut NativeCtx<'call, '_>, cursor: &mut Cursor) -> Result<T, NativeFault> {
        let argument = cursor.reference(cx);
        cx.decode_dto(&argument)
    }

    fn view<'a, 'call>(_: &'a NativeCtx<'call, '_>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

impl<T: DtoDefinition> Input<Record> for T
where
    T::Codec: RegisteredCodec<T>,
{
    type Staged<'call> = T;
    type View<'a> = T;

    fn ty(resolve: &DtoIndex) -> Option<Ty> {
        resolve.resolve::<T>()
    }

    fn decode<'call>(cx: &mut NativeCtx<'call, '_>, cursor: &mut Cursor) -> Result<T, NativeFault> {
        let argument = cursor.reference::<T>(cx);
        let root = cx.root_argument(&argument)?;
        Ok(decode_registered(
            DtoValue::from_root(root),
            &mut cx.conversion(),
            0,
        )?)
    }

    fn view<'a, 'call>(_: &'a NativeCtx<'call, '_>, value: T) -> Result<T, NativeFault> {
        Ok(value)
    }
}

trait ContextArg<K> {
    type Slot: Parameter;
}

impl<T: Scalar> ContextArg<Value> for T {
    type Slot = T;
}

impl ContextArg<Text> for NativeRef<'static, str> {
    type Slot = &'static str;
}

impl<T: NativeData + ManagedType> ContextArg<Payload> for NativeRef<'static, Managed<T>> {
    type Slot = Managed<T>;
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
            $($param: Input<$kind>,)*
        {
            fn prepare(self, resolve: &DtoIndex) -> Option<Callback> {
                let signature = Signature {
                    params: vec![$($param::ty(resolve)?),*],
                    result: R::result(resolve)?,
                };
                Some(callback(signature,None,R::storage().into_iter().collect(), Arc::new(move |mut cx, bases| {
                    let mut next = Cursor { bases, next: bases };
                    let _ = &mut next;
                    $(let $arg = $param::decode(&mut cx, &mut next)?;)*
                    let value = self($($param::view(&cx, $arg)?),*);
                    value.finish(&mut cx)
                })))
            }
        }

        impl<Func,R,$($param,)*> ContextWitness<($($param,)*),R> for Func
        where
            Func: Fn(&mut NativeCtx<'static, 'static>, $($param),*) -> R,
        {}

        impl<Func,R,K,$($param,$kind,)*> IntoCallback<Context, (K, $(($param,$kind),)*)> for Func
        where
            Func: ContextWitness<($($param,)*),R> + Send + Sync + 'static,
            Func: for<'call> Fn(&mut NativeCtx<'call, '_>, $(<$param::Slot as Parameter>::Decoded<'call>),*) -> R,
            R: Return<K>,
            $($param: ContextArg<$kind>,)*
        {
            fn prepare(self, resolve: &DtoIndex) -> Option<Callback> {
                let signature = Signature {
                    params: vec![$(<$param::Slot as Parameter>::ty()),*],
                    result: R::result(resolve)?,
                };
                let mut storage = Vec::new();
                $(storage.extend(<$param::Slot as Parameter>::storage());)*
                storage.extend(R::storage());
                Some(callback(signature,None,storage,Arc::new(move |mut cx,bases| {
                    let mut args = Arguments::new(&cx,bases);
                    let _ = &mut args;
                    $(let $arg = <$param::Slot as Parameter>::decode(&mut args)?;)*
                    self(&mut cx,$($arg),*).finish(&mut cx)
                })))
            }
        }
    };
}

infer!();
infer!(A I a);
infer!(A I a, B J b);
infer!(A I a, B J b, C L c);
infer!(A I a, B J b, C L c, D M d);
infer!(A I a, B J b, C L c, D M d, E N e);
infer!(A I a, B J b, C L c, D M d, E N e, F O f);
infer!(A I a, B J b, C L c, D M d, E N e, F O f, G P g);
infer!(A I a, B J b, C L c, D M d, E N e, F O f, G P g, H Q h);

macro_rules! method {
    ($access:ident $loan:ident $borrow:ident [$($mut:tt)*] [$($cancel:ident: $token:ty)?], $($param:ident $arg:ident),*) => {
        impl<Func,R,K,T,$($param,)*> IntoCallback<Method, ($loan,T,K,$($param,)*)> for Func
        where
            T: NativeData + ManagedType,
            Func: Fn($($token,)? &$($mut)* T, $($param),*) -> R + Send + Sync + 'static,
            R: Return<K>,
            $($param: Scalar,)*
        {
            fn prepare(self, resolve: &DtoIndex) -> Option<Callback> {
                let signature = Signature {
                    params: vec![T::ty(),$(Ty::builtin($param::TYPE)),*],
                    result: R::result(resolve)?,
                };
                let storage = StorageUse::managed::<T>().into_iter().chain(R::storage()).collect();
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

macro_rules! methods {
    ($($param:ident $arg:ident),*) => {
        method!(Shared Shared borrow [] [], $($param $arg),*);
        method!(Mutable Unique borrow_mut [mut] [], $($param $arg),*);
        method!(Shared SharedWithCancel borrow [] [cancel: &CancellationToken], $($param $arg),*);
        method!(Mutable UniqueWithCancel borrow_mut [mut] [cancel: &CancellationToken], $($param $arg),*);
    }
}

methods!();
methods!(A a);
methods!(A a, B b);
methods!(A a, B b, C c);
methods!(A a, B b, C c, D d);
methods!(A a, B b, C c, D d, E e);
methods!(A a, B b, C c, D d, E e, F f);
