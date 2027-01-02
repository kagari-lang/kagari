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
        binding::{NativeFault, NativeOutput, NativeValue, arguments::ArgumentCursor},
        provider::{Async, Callback, IntoCallback, Pending, ProviderIndex, ValueUses},
    },
    task::{ProducerOwner, discard_panic},
    vm::{Fault, conversion::element::Types, native::NativeCtx},
};

use super::{Input, callback};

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

fn signature<R: PendingValue>(types: Types<'_>, params: Vec<Ty>) -> Option<Signature> {
    if !params.iter().all(|ty| types.detached(ty)) {
        return None;
    }
    Some(Signature {
        params,
        result: future_type(R::pending_type(types)?),
    })
}

pub(super) fn snapshot<T: Input<K, Staged = T>, K>(
    cx: &mut NativeCtx<'_, '_>,
    cursor: &mut ArgumentCursor,
) -> Result<T, NativeFault> {
    let index = cursor.ordinal();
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
    ($last:literal, $prepare:ident; $($idx:literal $param:ident $kind:ident $arg:ident),*) => {
        fn $prepare<R, $($param, $kind,)*>(
            owner: ProducerOwner,
            index: &ProviderIndex,
            start: impl Fn(Completion<R>, CancellationToken, $($param),*) -> Result<(), NativeFault> + Send + Sync + 'static,
        ) -> Option<Callback>
        where
            R: PendingValue,
            $($param: Input<$kind, Staged = $param> + Send + 'static,)*
        {
            let mut uses = ValueUses::default();
            let params = vec![$($param::ty(index, &mut uses)?),*];
            let signature = signature::<R>(Types::Preparing(index, &mut uses), params)?;
            let start = Arc::new(start);
            Some(callback(signature, None, uses, Arc::new(move |mut cx, bases| {
                let mut cursor = ArgumentCursor::new(bases);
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

infer!(0, prepare_0;);
call_arities!(infer);

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Mutex};

    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_derive::HostType;
    use kagari_types::ty::Ty;

    use crate::{
        api::{
            runtime::conversion::callback_type,
            value::{ArrayRoot, CallbackRoot, FutureRoot, HostRoot, StringRoot, TaskScopeRoot},
        },
        native::provider::{ContextUses, ProviderIndex},
        vm::conversion::element::Types,
    };

    use super::signature;

    #[test]
    fn callback_root_is_a_shareable_lease_not_a_detached_value() {
        type NotClone = Mutex<Rc<()>>;

        fn assert_lease<T: Send + Sync + Clone>() {}

        assert_lease::<CallbackRoot<(NotClone,), NotClone>>();

        #[derive(HostType)]
        struct Counter {
            value: i32,
        }

        let mut index = ProviderIndex::default();
        let id = DefinitionId::root(ModuleIdentity::root("hooks"))
            .unwrap()
            .child(DefinitionKind::HostType, "Counter", 0)
            .unwrap();
        index.insert_host::<Counter>(&id).unwrap();
        let mut uses = ContextUses::default();
        let callback =
            callback_type::<(StringRoot, ()), ArrayRoot<i32>>(&index, &mut uses).unwrap();
        let host =
            callback_type::<(HostRoot<Counter>,), HostRoot<Counter>>(&index, &mut uses).unwrap();
        for ty in [callback.clone(), Ty::array(Box::new(callback)), host] {
            assert!(
                signature::<i32>(Types::Preparing(&index, &mut uses.values), vec![ty]).is_none()
            );
        }
        assert!(callback_type::<(TaskScopeRoot,), ()>(&index, &mut uses).is_none());
        assert!(callback_type::<(), FutureRoot<i32>>(&index, &mut uses).is_none());
        assert!(callback_type::<(ArrayRoot<FutureRoot<i32>>,), ()>(&index, &mut uses).is_none());
    }
}
