use super::compact::{self, Counter};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{
        CompactProviders, HostCtx, HostDeclaration, HostFn, HostOutput, HostPackage, HostRoot,
        NativeFault, NativeRef, RegisteredHost, SharedHost,
    },
    error::RuntimeErrorKind,
};
use std::{
    slice,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

type Destination = Arc<Mutex<Option<Arc<RegisteredHost<Counter>>>>>;

#[derive(Default)]
struct CounterState {
    destination: Destination,
    calls: Arc<AtomicUsize>,
}

struct ReadTuple;

impl HostFn for ReadTuple {
    type Args = (SharedHost<Counter, CounterState>, i32);
    type Output = (HostOutput<Counter>, i32);

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver, amount): (NativeRef<'call, SharedHost<Counter, CounterState>>, i32),
    ) -> Result<Self::Output, NativeFault> {
        ctx.read(&receiver, |state| {
            state.calls.fetch_add(1, Ordering::SeqCst);
            let destination = state.destination.lock().unwrap();
            let candidate = destination
                .as_ref()
                .ok_or(NativeFault::Failed("missing test destination"))?;
            Ok((HostOutput::registered(candidate), amount))
        })?
    }
}

#[test]
fn interface_method_results_validate_nested_host_roots() {
    let cancel = CancellationToken::default();
    let evidence = compact::nested_evidence();
    let bytes = compact::emit(
        &[],
        include_str!("../../fixtures/host_interfaces/reader-nested.kgr"),
        include_str!("../../fixtures/host_interfaces/counter-nested.kgr"),
        include_str!("../../fixtures/host_interfaces/client-nested.kgr"),
        evidence.clone(),
        &cancel,
    );
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&evidence),
        &cancel,
        |package| {
            let schema = package.bind_type::<CounterState>(&Counter::declaration())?;
            package.bind_host_native::<ReadTuple>(&evidence.native_declarations[0].declaration)?;
            Ok(schema)
        },
    )
    .unwrap();
    let program = engine
        .link(compact::decode(&bytes, &cancel), &cancel)
        .unwrap();
    let run = program.bind::<(HostRoot<Counter>,), i32>("run").unwrap();
    let project = program
        .bind::<(HostRoot<Counter>,), HostRoot<Counter>>("project")
        .unwrap();

    let mut actor = program.runtime(Default::default());
    let original = CounterState::default();
    let original_target = original.destination.clone();
    let original_calls = original.calls.clone();
    let original = Arc::new(
        actor
            .register_host::<Counter, _>(&schema, original)
            .unwrap(),
    );
    let original_root = actor.root_host(&original).unwrap();

    let alternate = CounterState::default();
    *alternate.destination.lock().unwrap() = Some(original.clone());
    let alternate_calls = alternate.calls.clone();
    let alternate = Arc::new(
        actor
            .register_host::<Counter, _>(&schema, alternate)
            .unwrap(),
    );
    *original_target.lock().unwrap() = Some(alternate.clone());

    assert_eq!(
        actor
            .call_with_cancel(run, (&original_root,), &cancel)
            .unwrap(),
        42
    );
    assert_eq!(original_calls.load(Ordering::SeqCst), 2);
    let returned = actor
        .call_with_cancel(project, (&original_root,), &cancel)
        .unwrap();
    assert_eq!(
        actor.call_with_cancel(run, (&returned,), &cancel).unwrap(),
        42
    );
    assert_eq!(original_calls.load(Ordering::SeqCst), 3);
    assert_eq!(alternate_calls.load(Ordering::SeqCst), 2);

    let mut foreign = program.runtime(Default::default());
    let foreign = Arc::new(
        foreign
            .register_host::<Counter, _>(&schema, CounterState::default())
            .unwrap(),
    );
    *original_target.lock().unwrap() = Some(foreign);
    let error = actor
        .call_with_cancel(project, (&original_root,), &cancel)
        .err()
        .unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("different actor"), "{error}");
    assert_eq!(original_calls.load(Ordering::SeqCst), 4);

    *original_target.lock().unwrap() = Some(original.clone());
    let error = actor
        .call_with_cancel(project, (&original_root,), &cancel)
        .err()
        .unwrap();
    assert_eq!(
        error.kind(),
        RuntimeErrorKind::HostBorrowConflict,
        "{error}"
    );
    assert_eq!(original_calls.load(Ordering::SeqCst), 5);

    actor.remove_host::<Counter>(&alternate).unwrap();
    *original_target.lock().unwrap() = Some(alternate);
    let error = actor
        .call_with_cancel(project, (&original_root,), &cancel)
        .err()
        .unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(
        error.to_string().contains("stale Host capability"),
        "{error}"
    );
    assert_eq!(original_calls.load(Ordering::SeqCst), 6);

    let healthy = actor
        .register_host::<Counter, _>(&schema, CounterState::default())
        .unwrap();
    *original_target.lock().unwrap() = Some(Arc::new(healthy));
    assert_eq!(
        actor
            .call_with_cancel(run, (&original_root,), &cancel)
            .unwrap(),
        42
    );
    assert_eq!(original_calls.load(Ordering::SeqCst), 8);
}
