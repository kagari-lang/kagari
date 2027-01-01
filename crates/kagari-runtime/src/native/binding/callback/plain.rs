//! Inject call-scoped state without consuming script argument positions.

use std::{any::TypeId, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_types::callable::Signature;

use crate::{
    native::{
        binding::{
            Adapter, BoundThunk, NativeFault, NativeInvoker, Operation, ResultEncoding,
            host::HostAdapter,
        },
        provider::{ActorData, Callback, IntoCallback, Plain, ProviderIndex},
    },
    vm,
};

use super::{
    Cursor, Return, callback,
    slices::{AllowsReturn, PlainArg, check_aliases, needs_check},
};

// Only the callback is shared across actors. The requested data need not be Sync.
trait Injection {
    type View<'a>;

    fn borrow(slot: &mut vm::ActorData) -> Result<Self::View<'_>, NativeFault>;
}

impl Injection for () {
    type View<'a> = ();

    fn borrow(_: &mut vm::ActorData) -> Result<(), NativeFault> {
        Ok(())
    }
}

impl<D: Send + 'static> Injection for &D {
    type View<'a> = ActorData<&'a D>;

    fn borrow(slot: &mut vm::ActorData) -> Result<Self::View<'_>, NativeFault> {
        slot.get().map(ActorData)
    }
}

impl<D: Send + 'static> Injection for &mut D {
    type View<'a> = ActorData<&'a mut D>;

    fn borrow(slot: &mut vm::ActorData) -> Result<Self::View<'_>, NativeFault> {
        slot.get_mut().map(ActorData)
    }
}

// The prefix distinguishes inference shapes only. The concrete Fn bound infers
// the carriers; the higher-ranked bound admits only call-scoped projections.
macro_rules! prefix {
    ($prepare:ident, [$($data:ident)?] $loan:ty, |$cancel:tt, $actor:tt| [$($name:ident: $ty:ty),*];
     $($param:ident $kind:ident $arg:ident),*) => {
        impl<Func, R, K, $($data,)? $($param, $kind,)*>
            IntoCallback<Plain, (fn($($ty),*), K, $(($param, $kind),)*)> for Func
        where
            $($data: Send + 'static,)?
            Func: Fn($($ty,)* $($param),*) -> R + Send + Sync + 'static,
            Func: for<'a> Fn($($ty,)* $($param::View<'a>),*) -> R,
            R: Return<K>,
            $($param: PlainArg<$kind>, $kind: AllowsReturn<K>,)*
        {
            fn prepare(self, resolve: &ProviderIndex) -> Option<Callback> {
                $prepare::<$loan, R, K, $($param, $kind,)*>(resolve, move |$cancel, $actor, $($arg),*| {
                    self($($name,)* $($arg),*)
                })
            }
        }
    };
}

macro_rules! infer {
    ($last:literal, $prepare:ident; $($idx:literal $param:ident $kind:ident $arg:ident),*) => {
        fn $prepare<I: Injection, R: Return<K>, K, $($param, $kind,)*>(
            resolve: &ProviderIndex,
            invoke: impl for<'a> Fn(&'a CancellationToken, I::View<'a>, $($param::View<'a>),*) -> R
                + Send + Sync + 'static,
        ) -> Option<Callback>
        where
            $($param: PlainArg<$kind>, $kind: AllowsReturn<K>,)*
        {
            let mut storage = Vec::new();
            let signature = Signature {
                params: vec![$($param::parameter(resolve)?),*],
                result: R::result(resolve, &mut storage)?,
            };
            let hosts: &[Option<TypeId>] = &[$($param::HOST),*];
            let thunk: Arc<BoundThunk> = Arc::new(move |mut cx, bases| {
                let mut cursor = Cursor { bases, next: bases };
                let _ = &mut cursor;
                $(let $arg = $param::stage(&mut cx, &mut cursor)?;)*
                cx.check_cancel()?;
                if const { needs_check(&[$($param::ACCESS),*]) } {
                    let inputs = cx.string_inputs();
                    let _ = inputs;
                    check_aliases(&[$($param::loan(inputs, &$arg)),*])?;
                }
                let requests: &[_] = if const { false $(|| $param::HOST.is_some())* } {
                    &[$($param::request(&$arg)),*]
                } else {
                    &[]
                };
                let output = cx.with_borrowed_inputs(requests, |cancel, slot, inputs, views| {
                    let _ = (inputs, &views);
                    let data = I::borrow(slot)?;
                    // SAFETY: staging ended and all array writers are disjoint.
                    // Each argument is projected once, in declaration order.
                    Ok(invoke(cancel, data, $(unsafe { $param::project(inputs, $arg, views)? }),*))
                })?;
                output.finish(&mut cx)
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

        prefix!($prepare, [] (), |_, _| []; $($param $kind $arg),*);
        prefix!($prepare, [] (), |token, _| [token: &CancellationToken]; $($param $kind $arg),*);
        prefix!($prepare, [D] &D, |_, data| [data: ActorData<&D>]; $($param $kind $arg),*);
        prefix!($prepare, [D] &mut D, |_, data| [data: ActorData<&mut D>]; $($param $kind $arg),*);
        prefix!($prepare, [D] &D, |token, data| [token: &CancellationToken, data: ActorData<&D>]; $($param $kind $arg),*);
        prefix!($prepare, [D] &mut D, |token, data| [token: &CancellationToken, data: ActorData<&mut D>]; $($param $kind $arg),*);
    };
}

infer!(0, prepare_0;);
call_arities!(infer);
