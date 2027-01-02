use super::compact::{self, Counter, READER};
use crate::patch::replacement;
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::{JitMode, engine::with_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::PackageBytes;
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari_exec::declarations::host::HostPassingStyle;
use kagari_runtime::{
    compact::{
        CompactProviders, Declared, Engine, HostCtx, HostDeclaration, HostFn, HostPackage,
        HostRoot, HostSchema, NativeFault, NativeRef, Runtime, RuntimeLimits, SharedHost,
        SharedProgram, TypedFunc, UniqueHost, Update,
    },
    error::RuntimeErrorKind,
};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari_types::scalar::BuiltinType;
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use std::time::{Duration, Instant};
use std::{
    slice,
    sync::{Arc, Mutex},
};

const PROVIDER: &str = include_str!("../../fixtures/host_interfaces/counter-reentry.kgr");
const FIRST: &str = include_str!("../../fixtures/host_interfaces/client-reentry.kgr");
const SECOND: &str = include_str!("../../fixtures/host_interfaces/client-reloaded.kgr");

type HostArgument = (HostRoot<Counter, Declared>,);
type RetainedRoot = Arc<Mutex<Option<Arc<HostRoot<Counter, Declared>>>>>;

struct CounterState {
    answer: TypedFunc<(), i32>,
    mutate: TypedFunc<HostArgument, i32>,
    retained: RetainedRoot,
    publication: Mutex<Option<(SharedProgram, Update)>>,
    writes: i32,
}

struct ReentrantRead;

impl HostFn for ReentrantRead {
    const REENTRANT: bool = true;

    type Args = (SharedHost<Counter, CounterState>, i32);
    type Output = i32;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver, amount): (NativeRef<'call, SharedHost<Counter, CounterState>>, i32),
    ) -> Result<i32, NativeFault> {
        ctx.actor_data_mut::<Vec<i32>>()?.push(amount);
        match amount {
            -1 => Err(NativeFault::Failed("expected host trap")),
            21 => {
                let answer = ctx.read(&receiver, |state| state.answer)?;
                ctx.reenter(answer, ())
            }
            22 => {
                let (mutate, root) = ctx.read(&receiver, |state| {
                    (
                        state.mutate,
                        state.retained.lock().unwrap().as_ref().unwrap().clone(),
                    )
                })?;
                let Err(NativeFault::Execution(error)) = ctx.reenter(mutate, (root.as_ref(),))
                else {
                    panic!("nested unique Host call accepted an already borrowed receiver");
                };
                assert_eq!(
                    error.kind(),
                    RuntimeErrorKind::HostBorrowConflict,
                    "{error}"
                );
                // A recoverable conflict leaves the outer callback usable.
                assert_eq!(ctx.actor_data::<Vec<i32>>()?.last(), Some(&amount));
                Ok(amount)
            }
            23 => {
                let (answer, (program, update)) = ctx.read(&receiver, |state| {
                    (
                        state.answer,
                        state.publication.lock().unwrap().take().unwrap(),
                    )
                })?;
                let mut peer = program.runtime(RuntimeLimits::default());
                assert_eq!(peer.call_with_cancel(answer, (), ctx.cancel()).unwrap(), 42);
                program.publish(update).unwrap();
                assert_eq!(peer.call_with_cancel(answer, (), ctx.cancel()).unwrap(), 43);
                ctx.reenter(answer, ())
            }
            _ => Ok(amount),
        }
    }
}

struct Touch;

impl HostFn for Touch {
    type Args = (UniqueHost<Counter, CounterState>,);
    type Output = i32;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (receiver,): (NativeRef<'call, UniqueHost<Counter, CounterState>>,),
    ) -> Result<i32, NativeFault> {
        ctx.write(&receiver, |state| {
            state.writes += 1;
            state.writes
        })
    }
}

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
#[test]
fn mapped_scoped_receiver_takes_one_unique_loan_per_call() {
    struct Add;

    impl HostFn for Add {
        type Args = (UniqueHost<Counter, i32>, i32);
        type Output = i32;

        fn call<'call>(
            ctx: &mut HostCtx<'_, 'call, '_>,
            (receiver, amount): (NativeRef<'call, UniqueHost<Counter, i32>>, i32),
        ) -> Result<i32, NativeFault> {
            ctx.write(&receiver, |sum| *sum += amount)?;
            Ok(amount)
        }
    }

    let cancel = CancellationToken::default();
    let mut evidence = compact::counter_evidence(BuiltinType::I32, false);
    let method = &mut evidence.native_declarations[0];
    let policy = method.function.host_policy.as_mut().unwrap();
    policy.passing[0] = HostPassingStyle::UniqueBorrow;
    policy.effects.may_mutate_host_state = true;
    let bytes = compact::emit(
        &[],
        READER,
        include_str!("../../fixtures/host_interfaces/counter-child.kgr"),
        include_str!("../../fixtures/host_interfaces/client-child.kgr"),
        evidence.clone(),
        &cancel,
    );
    for mode in [JitMode::Eager, JitMode::Tiered] {
        let (engine, schema) = HostPackage::install_with_providers(
            CompactProviders::core(&cancel).unwrap(),
            slice::from_ref(&evidence),
            &cancel,
            |package| {
                let schema = package.bind_type::<i32>(&Counter::declaration())?;
                package.bind_host_native::<Add>(&evidence.native_declarations[0].declaration)?;
                Ok(schema)
            },
        )
        .unwrap();
        let program = with_jit(engine, mode)
            .unwrap()
            .link(compact::decode(&bytes, &cancel), &cancel)
            .unwrap();
        let run = program.bind_scoped::<i32, (), i32>("run", &schema).unwrap();
        let mut actor = program.runtime(Default::default());
        let start = Instant::now();
        loop {
            let mut sum = 0;
            actor.start_backend_observation();
            assert_eq!(actor.scope_host(&run, &mut sum, ()).unwrap(), 42);
            assert_eq!(sum, 42);
            let counts = actor.take_backend_observation().unwrap();
            if counts.jit > 0 && counts.interpreted == 0 {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20));
        }
    }
}

#[test]
fn rooted_host_interfaces_keep_live_loans_across_reentry_reload_and_trap_cleanup() {
    let cancel = CancellationToken::default();
    let evidence = compact::reentry_evidence();
    let emit = |client| compact::emit(&[], READER, PROVIDER, client, evidence.clone(), &cancel);
    let first = emit(FIRST);
    let second = emit(SECOND);
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&evidence),
        &cancel,
        |package| {
            let schema = package.bind_type::<CounterState>(&Counter::declaration())?;
            package
                .bind_host_native::<ReentrantRead>(&evidence.native_declarations[0].declaration)?;
            package.bind_host_native::<Touch>(&evidence.native_declarations[1].declaration)?;
            Ok(schema)
        },
    )
    .unwrap();
    exercise(&engine, &schema, &first, &second, false);
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    exercise(
        &with_jit(engine, JitMode::Eager).unwrap(),
        &schema,
        &first,
        &second,
        true,
    );
}

fn exercise(
    engine: &Engine,
    schema: &Arc<HostSchema>,
    first: &[PackageBytes],
    second: &[PackageBytes],
    jit: bool,
) {
    let cancel = CancellationToken::default();
    let program = engine
        .link(compact::decode(first, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let save = program.bind::<HostArgument, ()>("save").unwrap();
    let saved = program.bind::<(i32,), i32>("read_saved").unwrap();
    let fresh = program
        .bind::<(HostRoot<Counter, Declared>, i32), i32>("read_fresh")
        .unwrap();
    let clear = program.bind::<(), ()>("clear").unwrap();
    let mutate = program.bind::<HostArgument, i32>("mutate").unwrap();
    let answer = program.bind::<(), i32>("answer").unwrap();

    let limits = RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    };
    let mut actor = program.runtime_with_data(limits, Vec::<i32>::new());
    let retained = RetainedRoot::default();
    let next = compact::decode(second, &cancel);
    let index = next
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("answer"))
        .unwrap();
    let (patch, owners) = replacement(next.program(), index, &cancel);
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let update = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, &cancel)
        .unwrap();
    let registration = actor
        .register_host_as::<Counter, _>(
            schema,
            CounterState {
                answer,
                mutate,
                retained: retained.clone(),
                publication: Mutex::new(Some((program.clone(), update))),
                writes: 0,
            },
        )
        .unwrap();
    let root = Arc::new(actor.root_host(&registration).unwrap());
    *retained.lock().unwrap() = Some(root.clone());
    actor
        .call_with_cancel(save, (root.as_ref(),), &cancel)
        .unwrap();
    assert_eq!(actor.call_with_cancel(saved, (21,), &cancel).unwrap(), 42);

    let check_frames = |actor: &mut Runtime, frames, operation: &str| {
        let counts = actor.take_backend_observation().unwrap();
        let expected = if jit { (0, frames, 0) } else { (frames, 0, 0) };
        assert_eq!(
            (counts.interpreted, counts.jit, counts.aot),
            expected,
            "{operation}"
        );
    };
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(saved, (22,), &cancel).unwrap(), 22);
    check_frames(&mut actor, 2, "read_saved and conflicting mutate");
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(mutate, (root.as_ref(),), &cancel)
            .unwrap(),
        1
    );
    check_frames(&mut actor, 1, "mutate after conflict");

    actor.start_backend_observation();
    let error = actor.call_with_cancel(saved, (-1,), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("expected host trap"), "{error}");
    check_frames(&mut actor, 1, "read_saved trap");
    assert_eq!(actor.actor_data::<Vec<i32>>().unwrap(), &[21, 22, -1]);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(mutate, (root.as_ref(),), &cancel)
            .unwrap(),
        2
    );
    check_frames(&mut actor, 1, "mutate after trap");

    drop(retained.lock().unwrap().take());
    drop(root);
    // Publish inside A's Host callback. B must adopt before A reenters Script.
    assert_eq!(actor.call_with_cancel(saved, (23,), &cancel).unwrap(), 42);
    assert_eq!(actor.call_with_cancel(saved, (21,), &cancel).unwrap(), 43);

    let root = actor.root_host(&registration).unwrap();
    assert_eq!(
        actor.call_with_cancel(fresh, (&root, 21), &cancel).unwrap(),
        43
    );

    // Only the saved interface supplies a receiver. Revocation must be checked
    // during dispatch even with the proxy still rooted in Rust.
    actor.remove_host(&registration).unwrap();
    actor.start_backend_observation();
    let revoked = actor.call_with_cancel(saved, (21,), &cancel).unwrap_err();
    assert_eq!(revoked.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(
        revoked.to_string().contains("stale Host capability"),
        "{revoked}"
    );
    check_frames(&mut actor, 1, "read_saved after revocation");
    assert_eq!(
        actor.actor_data::<Vec<i32>>().unwrap(),
        &[21, 22, -1, 23, 21, 21],
        "reload preserves the history and revocation rejects before the callback"
    );
    actor.call_with_cancel(clear, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(saved, (21,), &cancel).unwrap(), -1);
}
