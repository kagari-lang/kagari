//! Snapshot arguments on the actor, then start one detached producer on first drive.

use std::{
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::pin,
    sync::Arc,
    task::Poll,
};

use kagari_base::cancellation::CancellationToken;
use kagari_types::{callable::Signature, ty::Ty};

use crate::{
    api::{
        runtime::{
            completion::{Completion, PendingValue},
            diagnostics::ConversionStage,
        },
        value::future_type,
    },
    host::HostError,
    native::{
        binding::{NativeFault, NativeOutput, NativeValue},
        provider::{Async, Callback, IntoCallback, Pending, ProviderIndex},
    },
    task::{ProducerOwner, discard_panic},
    vm::{Fault, dto::element::Types, native::NativeCtx},
};

use super::{Cursor, Input, callback};

/// Queue callbacks and spawned futures share the same snapshot and endpoint.
/// The start guard handles panics while creating or handing off the future.
/// This boundary handles panics on subsequent polls by an external executor.
async fn worker<R: PendingValue>(work: impl Future<Output = R>, done: Completion<R>) {
    let mut work = pin!(work);
    let result = poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))) {
            Ok(poll) => poll.map(Ok),
            Err(payload) => Poll::Ready(Err(payload)),
        },
    )
    .await;
    match result {
        Ok(value) => {
            if let Err(error) = done.complete(value) {
                done.fail(HostError::new(error.to_string()));
            }
        }
        Err(payload) => {
            done.fail(HostError::new("Native worker panicked"));
            discard_panic(payload);
        }
    }
}

fn signature<R: PendingValue>(index: &ProviderIndex, params: Vec<Ty>) -> Option<Signature> {
    let types = Types::Preparing(index);
    if !params.iter().all(|ty| types.detached(ty)) {
        return None;
    }
    Some(Signature {
        params,
        result: future_type(R::pending_type(types)?),
    })
}

fn snapshot<T: Input<K, Staged = T>, K>(
    cx: &mut NativeCtx<'_, '_>,
    cursor: &mut Cursor,
) -> Result<T, NativeFault> {
    let index = cursor.next[0] - cursor.bases[0] + (cursor.next[1] - cursor.bases[1]);
    T::decode(cx, cursor).map_err(|error| match error.into_fault() {
        Fault::Cancelled => NativeFault::from(Fault::Cancelled),
        cause => NativeFault::from(ConversionStage::Input { index }.failure(cause)),
    })
}

// A spawner changes only how the producer starts. Its token is separate from
// the declared arguments and never changes the script signature.
macro_rules! spawned {
    ($prepare:ident, $mode:ty, $cancel:ident, [$($passed:ident : $token:ty)?], $($param:ident $kind:ident $arg:ident),*) => {
        impl<Func, Work, $($param, $kind,)*> IntoCallback<Async, ($mode, Work, $(($param, $kind),)*)> for Func
        where
            Func: Fn($($token,)? $($param),*) -> Work + Send + Sync + 'static,
            Work: Future + Send + 'static,
            Work::Output: PendingValue,
            $($param: Input<$kind, Staged = $param> + Send + 'static,)*
        {
            fn prepare(self, index: &ProviderIndex) -> Option<Callback> {
                let spawn = index.async_spawner()?.clone();
                let start = move |done: Completion<Work::Output>, $cancel: CancellationToken, $($arg: $param),*| {
                    let work = self($($passed,)? $($arg),*);
                    spawn(Box::pin(worker(work, done)));
                    Ok(())
                };
                $prepare::<Work::Output, $($param, $kind,)*>(ProducerOwner::Worker, index, start)
            }
        }
    };
}

macro_rules! infer {
    ($prepare:ident, $($param:ident $kind:ident $arg:ident),*) => {
        fn $prepare<R, $($param, $kind,)*>(
            owner: ProducerOwner,
            index: &ProviderIndex,
            start: impl Fn(Completion<R>, CancellationToken, $($param),*) -> Result<(), NativeFault> + Send + Sync + 'static,
        ) -> Option<Callback>
        where
            R: PendingValue,
            $($param: Input<$kind, Staged = $param> + Send + 'static,)*
        {
            let signature = signature::<R>(index, vec![$($param::ty(index)?),*])?;
            let start = Arc::new(start);
            Some(callback(signature, None, Vec::new(), Arc::new(move |mut cx, bases| {
                let mut cursor = Cursor { bases, next: bases };
                let _ = &mut cursor;
                $(let $arg = snapshot::<$param, $kind>(&mut cx, &mut cursor)?;)*
                let start = start.clone();
                let future = cx.try_pending::<R>(owner, move |done, token| start(done, token, $($arg),*))?;
                Ok(NativeOutput::Value(NativeValue::Ref(future.0)))
            })))
        }

        impl<Func, R, $($param, $kind,)*> IntoCallback<Pending, (R, $(($param, $kind),)*)> for Func
        where
            Func: Fn(Completion<R>, CancellationToken, $($param),*) -> Result<(), NativeFault> + Send + Sync + 'static,
            R: PendingValue,
            $($param: Input<$kind, Staged = $param> + Send + 'static,)*
        {
            fn prepare(self, index: &ProviderIndex) -> Option<Callback> {
                $prepare::<R, $($param, $kind,)*>(ProducerOwner::Host, index, self)
            }
        }

        spawned!($prepare, (), _cancel, [], $($param $kind $arg),*);
        spawned!($prepare, CancellationToken, cancel, [cancel: CancellationToken], $($param $kind $arg),*);
    };
}

infer!(prepare_0,);
infer!(prepare_1, A I a);
infer!(prepare_2, A I a, B J b);
infer!(prepare_3, A I a, B J b, C L c);
infer!(prepare_4, A I a, B J b, C L c, D M d);
infer!(prepare_5, A I a, B J b, C L c, D M d, E N e);
infer!(prepare_6, A I a, B J b, C L c, D M d, E N e, F O f);
infer!(prepare_7, A I a, B J b, C L c, D M d, E N e, F O f, G P g);
infer!(prepare_8, A I a, B J b, C L c, D M d, E N e, F O f, G P g, H Q h);
