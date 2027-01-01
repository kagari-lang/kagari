use super::compact::{self, Counter};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    edit::rewrite,
    program::CompactProgram,
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_exec::abi::representation::SlotType;
use kagari_runtime::{
    compact::{
        CompactProviders, Declared, HostCtx, HostDeclaration, HostFn, HostOutput, HostPackage,
        HostRoot, HostSchema, NativeFault, NativeRef, Program, RegisteredHost, SharedHost,
    },
    error::RuntimeErrorKind,
};
use kagari_types::ty::Ty;
use std::{
    slice,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

type Destination = Arc<Mutex<Option<Arc<RegisteredHost<Counter, Declared>>>>>;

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
    let product = compact::decode(&bytes, &cancel);
    let draft = product.program().clone();
    let program = engine.link(product, &cancel).unwrap();
    let limit = program.public_type("CounterLimit", &[]).unwrap().ty;
    let edited = with_range_store(draft, limit, &cancel);
    let storing = engine.link(edited, &cancel).unwrap();
    check_range_store(&program, &storing, &schema);
    let run = program
        .bind::<(HostRoot<Counter, Declared>,), i32>("run")
        .unwrap();
    let project = program
        .bind::<(HostRoot<Counter, Declared>,), HostRoot<Counter, Declared>>("project")
        .unwrap();

    let mut actor = program.runtime(Default::default());
    let original = CounterState::default();
    let original_target = original.destination.clone();
    let original_calls = original.calls.clone();
    let original = Arc::new(
        actor
            .register_host_as::<Counter, _>(&schema, original)
            .unwrap(),
    );
    let original_root = actor.root_host(&original).unwrap();

    let alternate = CounterState::default();
    *alternate.destination.lock().unwrap() = Some(original.clone());
    let alternate_calls = alternate.calls.clone();
    let alternate = Arc::new(
        actor
            .register_host_as::<Counter, _>(&schema, alternate)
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
            .register_host_as::<Counter, _>(&schema, CounterState::default())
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

    actor.remove_host(&alternate).unwrap();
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
        .register_host_as::<Counter, _>(&schema, CounterState::default())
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

// The source only projects a tuple. Independently add a store of the same
// argument into the exported RangeTo before that scalar projection.
fn with_range_store(
    mut draft: CompactProgram,
    limit: Ty,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let types = &mut draft.modules[draft.root.index()].structures;
    let layout = types.iter().position(|ty| ty == &limit).unwrap_or_else(|| {
        types.push(limit.clone());
        types.len() - 1
    });
    let body = draft
        .functions
        .iter_mut()
        .find(|f| f.identity.declaration.name() == Some("inspect_endpoint"))
        .unwrap();
    assert_eq!(body.max_out_refs, 0);
    let dst = u32::try_from(body.refs.len()).unwrap();
    body.refs.push(SlotType::Value(limit));
    body.max_out_refs = 1;
    let store = Operands::Construct {
        ref_base: dst + 1,
        scalar_base: 0,
        dst,
        layout: u32::try_from(layout).unwrap(),
        variant: None,
    };
    rewrite(body, cancel, |op| {
        let original = (op.opcode, op.operands);
        if op.start_pc == 0 {
            vec![
                (Opcode::MoveToOutRef, Operands::Ab { a: dst + 1, b: 0 }),
                (Opcode::MakeStruct, store),
                original,
            ]
        } else {
            vec![original]
        }
    })
    .unwrap();
    let edited = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let packages = CompactArtifact::from_verified(edited, cancel)
        .unwrap()
        .to_packages(cancel)
        .unwrap();
    compact::decode(&packages, cancel)
}

fn check_range_store(original: &Program, storing: &Program, schema: &Arc<HostSchema>) {
    let inspect = original
        .bind_scoped::<CounterState, (), i32>("inspect_counter", schema)
        .unwrap();
    assert_eq!(
        original
            .runtime(Default::default())
            .scope_host(&inspect, &mut CounterState::default(), ())
            .unwrap(),
        42
    );
    let scoped = storing
        .bind_scoped::<CounterState, (), i32>("inspect_counter", schema)
        .unwrap();
    let durable = storing
        .bind::<(HostRoot<Counter, Declared>,), i32>("inspect_counter")
        .unwrap();
    let mut actor = storing.runtime(Default::default());
    let loan = actor
        .scope_host(&scoped, &mut CounterState::default(), ())
        .unwrap_err();
    let registered = actor
        .register_host_as::<Counter, _>(schema, CounterState::default())
        .unwrap();
    let root = actor.root_host(&registered).unwrap();
    let owned = actor.call(durable, (&root,)).unwrap_err();
    for error in [loan, owned] {
        assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
        assert_eq!(
            error.to_string(),
            "direct Host capabilities cannot enter ordinary script storage"
        );
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("inspect_endpoint"));
        assert_eq!(at.word_pc(), 1);
    }
    actor.remove_host(&registered).unwrap();
}
