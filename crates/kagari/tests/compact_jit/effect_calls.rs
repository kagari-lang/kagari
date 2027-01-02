mod script_failure;

use super::{
    compile, counted_entries, function_ref, instructions, link_jit, opcode_pc, release_lowering,
    scratch_for, warm_inline_call,
};
use crate::edit::editor;
use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    native::jit,
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::{
            HostCallPolicy, HostFunctionEffects, HostPassingStyle, HostReflectionPolicy,
            HostTypeOwnership, HostTypePolicy,
        },
    },
    ids::FunctionRef,
    jit::JitInstruction,
    native_import::binding_id,
};
use kagari_runtime::{
    compact::{
        CompactProviders, DebugPoint, Declared, DriveStatus, Engine, ErrorSource, HostCtx,
        HostDeclaration, HostFn, HostPackage, HostRoot, NativeCtx, NativeFault, NativeFn,
        NativeRef, Parameter, Runtime, RuntimeLimits, StringRoot, TypedFunc, UniqueHost, typed,
    },
    error::RuntimeErrorKind,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
#[cfg(feature = "stdlib")]
use kagari_stdlib::{io, portable};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    ty::Ty,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind, panic_any},
    ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const HOST_URI: &str = "memory:///j05-host-client.kgr";
const HOST_CLIENT: &str = include_str!("../fixtures/embedding/jit/j05-host-client.kgr");
const HOST_PROVIDER: &str = include_str!("../fixtures/embedding/jit/j05-host-provider.kgr");
const CLOSURE_V1: &str = include_str!("../fixtures/embedding/jit/j05-closure-v1.kgr");
const CLOSURE_V2: &str = include_str!("../fixtures/embedding/jit/j05-closure-v2.kgr");
const STATICS: &str = include_str!("../fixtures/embedding/jit/j05-statics.kgr");
const DYNAMIC: &str = include_str!("../../../../benchmarks/suites/matched/micro_ops/dynamic.kgr");
const VALUES: &str = include_str!("../../../../benchmarks/suites/matched/micro_ops/values.kgr");

fn native_declaration(
    owner: &ModuleIdentity,
    name: &str,
    args: &[(&str, Ty)],
    host_policy: Option<HostCallPolicy>,
) -> NativeDeclaration {
    let declaration = binding_id(owner, name).unwrap();
    NativeDeclaration {
        declaration: declaration.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: name.into(),
                params: args
                    .iter()
                    .map(|(name, ty)| Param {
                        name: (*name).into(),
                        ty: ty.clone(),
                        mutable: false,
                    })
                    .collect(),
                generic_params: vec![],
                bounds: vec![],
                return_type: i32::ty(),
            },
            implementation: CallableImplementation::Native(declaration),
            host_policy,
            method_policy: Default::default(),
        },
        callable_requirements: vec![],
        concrete_result: None,
    }
}

fn compile_with_provider(
    session: SourceSession,
    provider: (&ExecutableModule, &str),
    client: (&str, &str),
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let (contract, provider) = provider;
    let (uri, text) = client;
    let file = SourceFile::new(uri, text);
    let entry = file.id();
    let owner = &contract.identity;
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                file.module_identity().package().clone(),
                PackageScope {
                    dependency_aliases: [(
                        owner.package().as_str().into(),
                        owner.package().clone(),
                    )]
                    .into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let provider =
        SourceFile::new_in_module("memory:///jit-provider.kgr", provider, owner.clone()).unwrap();
    let session = session
        .with_providers(
            SourceSnapshot::single_file(Arc::new(provider)).with_packages(packages.clone()),
            vec![contract.clone()],
            cancel,
        )
        .unwrap();
    let checked = session
        .compile_snapshot(
            SourceSnapshot::single_file(Arc::new(file)).with_packages(packages),
            entry,
            cancel,
        )
        .unwrap_or_else(|error| panic!("check {uri}: {error:?}"));
    prepare(&checked, &release_lowering(cancel))
        .unwrap_or_else(|error| panic!("prepare {uri}: {error}"))
}

struct Driver;

impl HostDeclaration for Driver {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root("effect_probe"))
            .unwrap()
            .child(DefinitionKind::HostType, "Driver", 0)
            .unwrap()
    }
}

struct DriverState {
    producer: TypedFunc<(i32,), i32>,
    swallowed: Arc<AtomicBool>,
    attempts: i32,
}

struct Drive;

#[derive(Debug, PartialEq)]
struct ProviderPanic(i32);

impl HostFn for Drive {
    type Args = (UniqueHost<Driver, DriverState>, i32, i32);
    type Output = i32;

    const REENTRANT: bool = true;

    fn call<'call>(
        ctx: &mut HostCtx<'_, 'call, '_>,
        (driver, mode, seed): (NativeRef<'call, UniqueHost<Driver, DriverState>>, i32, i32),
    ) -> Result<i32, NativeFault> {
        let (producer, swallowed, attempts) = ctx.write(&driver, |state| {
            state.attempts += 1;
            (state.producer, state.swallowed.clone(), state.attempts)
        })?;
        *ctx.actor_data_mut::<i32>()? = seed;
        let result = ctx.reenter(producer, (seed,));
        match mode {
            0 if seed == 16384 => {
                let Err(NativeFault::Execution(error)) = result else {
                    panic!("expected nested heap exhaustion: {result:?}");
                };
                assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
                assert!(matches!(
                    ctx.reenter(producer, (10,)),
                    Err(NativeFault::Execution(prior)) if Arc::ptr_eq(&prior, &error)
                ));
                swallowed.store(true, Ordering::Relaxed);
                Ok(999)
            }
            1 if EXECUTION_CANCELLATION => {
                let Err(NativeFault::Execution(error)) = result else {
                    panic!("nested producer did not return an execution error: {result:?}");
                };
                assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
                // Even a wrong-type lookup must report the original reentry failure.
                for fault in [
                    ctx.actor_data::<bool>().unwrap_err(),
                    ctx.actor_data_mut::<i32>().unwrap_err(),
                ] {
                    assert!(matches!(fault, NativeFault::Execution(e) if Arc::ptr_eq(&e, &error)));
                }
                swallowed.store(true, Ordering::Relaxed);
                Ok(999)
            }
            1 => {
                assert_eq!(result?, 5);
                assert_eq!(*ctx.actor_data::<i32>()?, 5);
                Ok(999)
            }
            2 => panic_any(ProviderPanic(result?)),
            _ => {
                let output = result?;
                assert_eq!(*ctx.actor_data::<i32>()?, seed);
                Ok(output + attempts)
            }
        }
    }
}

struct CancelHere;

impl NativeFn for CancelHere {
    type Args = ();
    type Output = i32;

    fn call(ctx: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        // Cancel from inside the producer, after its JIT frame has been entered.
        assert_eq!(*ctx.actor_data::<i32>()?, -2);
        *ctx.actor_data_mut::<i32>()? = 5;
        ctx.cancel().cancel();
        Ok(5)
    }
}

struct CallerPc;

impl NativeFn for CallerPc {
    type Args = ();
    type Output = i32;

    fn call(ctx: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        let trace = ctx.capture_backtrace()?;
        if trace.frames()[0].function().declaration.name() == Some("deep") {
            assert_eq!(trace.frames().len(), 128);
            for (i, frame) in trace.frames().iter().enumerate() {
                assert_eq!(frame.function().declaration.name(), Some("deep"));
                assert!(!frame.tail_calls_elided());
                let call = if i == 0 { "caller_pc()" } else { "deep(n - 1)" };
                let source = frame.source().unwrap();
                assert_eq!(source_expression(source, HOST_URI, HOST_CLIENT), call);
            }
            return Ok(i32::try_from(trace.omitted_frames()).unwrap());
        }
        assert_eq!(trace.omitted_frames(), 0);
        let expected: &[_] = match trace.frames() {
            [_, _, _] => &[
                ("trace_child", "caller_pc()", false),
                ("trace_parent", "trace_child(next)", false),
                ("trace_entry", "trace_parent(1)", false),
            ],
            [_, _, _, _, _] => &[
                ("trace_tail", "caller_pc()", true),
                ("produce", "trace_tail(2)", false),
                ("interpreted", "drive(driver, 0, seed)", false),
                ("bridge_host", "interpreted(driver, seed)", false),
                ("through_host", "bridge_host(driver, seed)", false),
            ],
            _ => panic!("unexpected suspended script frames: {trace:?}"),
        };
        for (frame, &(name, call, elided)) in trace.frames().iter().zip(expected) {
            assert_eq!(frame.function().declaration.name(), Some(name));
            assert_eq!(frame.tail_calls_elided(), elided, "{name}");
            assert_eq!(
                source_expression(frame.source().unwrap(), HOST_URI, HOST_CLIENT),
                call
            );
        }
        Ok(trace.frames()[1].word_pc() as i32)
    }
}

pub(super) fn unused_host_engine(cancel: &CancellationToken) -> Engine {
    let mut contract = host_contract();
    contract.native_declarations.clear();
    let (engine, _) = HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        &[contract],
        cancel,
        |package| package.bind_type::<DriverState>(&Driver::declaration()),
    )
    .unwrap();
    engine
}

fn host_contract() -> ExecutableModule {
    let declaration = Driver::declaration();
    let owner = declaration.module();
    ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![
            native_declaration(
                owner,
                "drive",
                &[
                    ("driver", HostRoot::<Driver, Declared>::ty()),
                    ("mode", i32::ty()),
                    ("seed", i32::ty()),
                ],
                Some(HostCallPolicy {
                    passing: vec![
                        HostPassingStyle::UniqueBorrow,
                        HostPassingStyle::Owned,
                        HostPassingStyle::Owned,
                    ],
                    effects: HostFunctionEffects {
                        may_trap: true,
                        may_allocate: true,
                        may_call_host_services: true,
                        may_mutate_host_state: true,
                        ..Default::default()
                    },
                }),
            ),
            native_declaration(owner, "cancel_here", &[], None),
            native_declaration(owner, "caller_pc", &[], None),
        ],
        host_schemas: vec![TypeDeclaration {
            declaration,
            definition: TypeDef {
                name: "Driver".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        native_storage: vec![],
        host_fields: vec![],
    }
}

#[test]
fn jit_host_reentry_cannot_publish_after_cancellation_and_unwinds_to_rust() {
    let cancel = CancellationToken::default();
    let contract = host_contract();
    let product = compile_with_provider(
        SourceSession::core(None, &cancel).unwrap(),
        (&contract, HOST_PROVIDER),
        (HOST_URI, HOST_CLIENT),
        &cancel,
    );
    opcode_pc(&product, "run", Opcode::CallNative);
    opcode_pc(&product, "produce", Opcode::CallNative);
    opcode_pc(&product, "interpreted", Opcode::FormatBuiltin);
    let allocation_pc = opcode_pc(&product, "produce", Opcode::ArrayRepeatScalar);
    let producer_pc = opcode_pc(&product, "produce", Opcode::CallDirect) as i32;
    let second_pc = instructions(&product, "trace_parent")
        .iter()
        .filter(|op| op.opcode == Opcode::CallDirect)
        .nth(1)
        .expect("two calls to the same child")
        .start_pc as i32;
    // A Runtime-only call would report the same PC without exercising publication.
    for (name, expected) in [("trace_entry", 1), ("trace_parent", 2)] {
        let id = function_ref(&product, name);
        let body = jit::project(&product, id, &cancel).unwrap();
        let direct = body
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter(|op| matches!(op, JitInstruction::Direct(_)))
            .count();
        assert_eq!(direct, expected, "{name}");
    }
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&contract),
        &cancel,
        |package| {
            let schema = package.bind_type::<DriverState>(&Driver::declaration())?;
            package.bind_host_native::<Drive>(&contract.native_declarations[0].declaration)?;
            package.bind_native(
                &contract.native_declarations[1].declaration,
                typed::<CancelHere>(),
            )?;
            package.bind_native(
                &contract.native_declarations[2].declaration,
                typed::<CallerPc>(),
            )?;
            Ok(schema)
        },
    )
    .unwrap();
    let program = super::mixed_engine(engine, &product, "interpreted")
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let run = program
        .bind::<(HostRoot<Driver, Declared>, i32, i32), i32>("run")
        .unwrap();
    let scheduled = program
        .bind_async::<(HostRoot<Driver, Declared>, i32, i32), i32>("scheduled_run")
        .unwrap();
    let committed = program.bind::<(), i32>("committed").unwrap();
    let limits = RuntimeLimits {
        // Force collections during the reentered allocation loop.
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    };
    let mut actor = program.runtime_with_data(limits, 0_i32);
    let deep = program.bind::<(i32,), i32>("deep").unwrap();
    for (n, omitted) in [(127, 0), (128, 1), (132, 5)] {
        let before = actor.jit_entries();
        actor.start_backend_observation();
        assert_eq!(actor.call(deep, (n,)).unwrap(), n + omitted);
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
        let entries = counted_entries(1, n as u64 + 1);
        assert_eq!(actor.jit_entries() - before, entries);
    }

    // The first child returns zero. Only its sibling reaches the Native callback.
    let trace = program.bind::<(), i32>("trace_entry").unwrap();
    warm_inline_call(&mut actor, trace, &cancel, "trace_entry", second_pc, 4);
    let before = actor.jit_entries();
    assert_eq!(
        actor.call_with_cancel(trace, (), &cancel).unwrap(),
        second_pc
    );
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 4));

    let swallowed = Arc::new(AtomicBool::new(false));
    let registration = actor
        .register_host_as::<Driver, _>(
            &schema,
            DriverState {
                producer: program.bind("produce").unwrap(),
                swallowed: swallowed.clone(),
                attempts: 0,
            },
        )
        .unwrap();
    let root = actor.root_host(&registration).unwrap();

    // Warm the marker alone so each effectful call has exactly two script frames.
    assert_eq!(actor.call_with_cancel(committed, (), &cancel).unwrap(), 0);
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .call_with_cancel(run, (&root, 0, 10), &cancel)
            .unwrap(),
        32
    );
    assert_eq!(actor.jit_entries() - before, 2, "run and producer");

    let before = actor.jit_entries();
    let attempt = CancellationToken::default();
    if EXECUTION_CANCELLATION {
        let error = actor
            .call_with_cancel(run, (&root, 1, -2), &attempt)
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
        assert!(
            swallowed.load(Ordering::Relaxed),
            "provider never reached its Ok(999) path"
        );
    } else {
        assert_eq!(
            actor
                .call_with_cancel(run, (&root, 1, -2), &attempt)
                .unwrap(),
            997
        );
        assert!(!swallowed.load(Ordering::Relaxed));
    }
    assert_eq!(
        actor.jit_entries() - before,
        2,
        "cancelled producer entered JIT"
    );
    assert_eq!(actor.actor_data::<i32>(), Some(&5));
    let committed_after_attempt = if EXECUTION_CANCELLATION { 22 } else { 999 };
    assert_eq!(
        actor.call_with_cancel(committed, (), &cancel).unwrap(),
        committed_after_attempt
    );

    let before = actor.jit_entries();
    let panic = catch_unwind(AssertUnwindSafe(|| {
        actor.call_with_cancel(run, (&root, 2, 7), &cancel)
    }))
    .expect_err("provider panic did not resume to the Rust caller");
    assert_eq!(
        panic.downcast_ref::<ProviderPanic>(),
        Some(&ProviderPanic(15))
    );
    assert_eq!(actor.jit_entries() - before, 2);
    assert_eq!(actor.actor_data::<i32>(), Some(&7));
    assert_eq!(
        actor.call_with_cancel(committed, (), &cancel).unwrap(),
        committed_after_attempt
    );

    // Reacquire the same unique loan. Pre-fault Rust payload mutations survive.
    let before = actor.jit_entries();
    assert_eq!(
        actor.call_with_cancel(run, (&root, 0, 3), &cancel).unwrap(),
        14
    );
    assert_eq!(actor.jit_entries() - before, 2);
    assert_eq!(actor.actor_data::<i32>(), Some(&3));
    assert_eq!(actor.call_with_cancel(committed, (), &cancel).unwrap(), 11);

    let before = actor.jit_entries();
    let observed = actor
        .submit_with_cancel(scheduled, (&root, 0, 4), &cancel)
        .unwrap();
    assert!(observed.outcome().is_none());
    assert_eq!(
        actor.jit_entries(),
        before + 1,
        "native Future construction"
    );
    let mut saw_run = false;
    assert_eq!(
        actor
            .drive_observed(&mut |point: &mut DebugPoint<'_, '_>| {
                saw_run |= point.site(0).unwrap().function.declaration.name() == Some("run");
            })
            .unwrap(),
        DriveStatus::Idle
    );
    assert!(saw_run);
    assert_eq!(observed.outcome().unwrap().result().unwrap(), 18);
    assert_eq!(
        actor.jit_entries(),
        before + 1,
        "observation also disables JIT inside the Host callback's reentry"
    );
    assert_eq!(actor.call_with_cancel(committed, (), &cancel).unwrap(), 14);

    let before = actor.jit_entries();
    let native = actor
        .submit_with_cancel(scheduled, (&root, 0, 5), &cancel)
        .unwrap();
    assert!(native.outcome().is_none());
    assert_eq!(
        actor.jit_entries(),
        before + 1,
        "native Future construction"
    );
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(native.outcome().unwrap().result().unwrap(), 22);
    assert_eq!(
        actor.jit_entries() - before,
        3,
        "Future construction, run and the reentered producer enter JIT"
    );
    assert_eq!(actor.actor_data::<i32>(), Some(&5));
    assert_eq!(actor.call_with_cancel(committed, (), &cancel).unwrap(), 17);

    // JIT → private JIT → interpreter → Host → JIT. The array in the
    // outer caller and the tuple in the bridge must both survive collection.
    let through_host = program
        .bind::<(HostRoot<Driver, Declared>, i32), i32>("through_host")
        .unwrap();
    for (public, attempt, entries) in [(true, 7, 4), (false, 8, 2)] {
        actor.set_public_jit_entries(public);
        actor.start_backend_observation();
        let before = actor.jit_entries();
        let reply = 4096 + 23 + producer_pc + attempt;
        assert_eq!(
            actor
                .call_with_cancel(through_host, (&root, 23), &cancel)
                .unwrap(),
            24 + reply * 2 + 23 + 22
        );
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(
            (counts.interpreted, counts.jit, counts.aot),
            (1, entries, 0)
        );
        assert_eq!(actor.jit_entries() - before, counted_entries(entries, 4));
        assert_eq!(actor.call(committed, ()).unwrap(), reply);
    }

    // The ninth Host call reenters produce and mutates the same object.
    let read = program
        .bind::<(HostRoot<Driver, Declared>,), i32>("read_across_host")
        .unwrap();
    assert_eq!(
        actor.call_with_cancel(read, (&root,), &cancel).unwrap(),
        7 + 19 + 3 + 9
    );

    // Only the pending assignment holds the Slot across collecting reentry.
    // Plain assignment must skip the trapping getter and enter the setter once.
    let indexed = program
        .bind::<(HostRoot<Driver, Declared>, u64), i32>("indexed")
        .unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(indexed, (&root, 1), &cancel)
            .unwrap(),
        4096 + 29 + 10
    );
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 3, 0));

    // The provider tries another reentry and returns success. Neither may
    // replace the original fault or resume the bridge's pending store.
    swallowed.store(false, Ordering::Relaxed);
    actor.start_backend_observation();
    let error = actor.call(through_host, (&root, 16384)).unwrap_err();
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (1, 2, 0));
    assert!(swallowed.load(Ordering::Relaxed));
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    let site = error.location().unwrap();
    assert_eq!(site.function().declaration.name(), Some("produce"));
    assert_eq!(site.word_pc(), allocation_pc);
    assert_eq!(
        source_expression(site.source().unwrap(), HOST_URI, HOST_CLIENT),
        "[index; seed as u64]"
    );
    assert_eq!(
        actor.call(committed, ()).unwrap(),
        4096 + 23 + producer_pc + 8
    );
    // Attempt 12 reacquires the loan and commits exactly one new reply.
    assert_eq!(
        actor.call(through_host, (&root, 4)).unwrap(),
        5 + 21 * 2 + 4 + 3
    );
    assert_eq!(actor.call(committed, ()).unwrap(), 21);
}

fn source_expression<'a>(site: &ErrorSource, uri: &str, text: &'a str) -> &'a str {
    assert_eq!(site.uri(), uri);
    let span = site.span();
    &text[span.start as usize..span.end as usize]
}

#[test]
fn jit_retained_closure_uses_its_literal_and_helper_then_traps_in_current_body() {
    const URI: &str = "memory:///j05-closure.kgr";
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let lowering = release_lowering(&cancel);
    let checked = session
        .compile_source(SourceFile::new(URI, CLOSURE_V1))
        .unwrap();
    let product = prepare(&checked, &lowering).unwrap();
    let closure = instructions(&product, "save")
        .iter()
        .find_map(|op| match op.operands {
            Operands::MakeClosure { target, .. } => Some(FunctionRef::new(target as usize)),
            _ => None,
        })
        .expect("save did not construct a generated closure");
    let closure_ops = product.instructions(closure).unwrap();
    assert!(
        closure_ops
            .iter()
            .any(|op| matches!(op.opcode, Opcode::LoadString | Opcode::LoadStringWide))
    );
    let exact_call = closure_ops
        .iter()
        .find(|op| op.opcode == Opcode::CallHelper)
        .unwrap();
    let Operands::CallDirect { target, .. } = exact_call.operands else {
        panic!("expected direct helper operands");
    };
    let helper = product
        .function(FunctionRef::new(target as usize))
        .unwrap()
        .identity
        .clone();

    assert!(closure_ops.iter().any(|op| op.opcode == Opcode::CallDirect));
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .require_jit_entry()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let save = program.bind::<(i32,), ()>("save").unwrap();
    let invoke = program.bind::<(i32,), StringRoot>("invoke").unwrap();
    let current = program.bind::<(i32,), i32>("current").unwrap();
    let limits = RuntimeLimits {
        max_heap_bytes: 8192,
        ..Default::default()
    };
    let mut actor = program.runtime(limits);
    let mut peer = program.runtime(limits);
    let initial = peer.run_entry_with_cancel(&cancel).unwrap();
    assert!(peer.entry_failure(&initial).unwrap().is_none());
    peer.call_with_cancel(save, (0,), &cancel).unwrap();
    peer.call_with_cancel(save, (41,), &cancel).unwrap();
    // Initialize TRACE before the four-frame helper route stores the Err.
    let initial = actor.run_entry_with_cancel(&cancel).unwrap();
    assert!(actor.entry_failure(&initial).unwrap().is_none());
    // Populate the weak table and page first. Retain the second closure
    // across reload so a stale capture or a lost lease is observable.
    actor.call_with_cancel(save, (0,), &cancel).unwrap();
    actor.call_with_cancel(save, (17,), &cancel).unwrap();
    let first = actor.call_with_cancel(invoke, (1,), &cancel).unwrap();
    assert_eq!(actor.borrow(&first).unwrap(), "retained-v1");
    let marker = actor.run_entry_with_cancel(&cancel).unwrap();
    let failure = actor.entry_failure(&marker).unwrap().expect("v1 hash");
    assert_eq!(failure.payload.scalar::<i32>(), Some(17));
    let v1_trap = actor.call_with_cancel(current, (0,), &cancel).unwrap_err();
    assert_eq!(v1_trap.kind(), RuntimeErrorKind::ScriptTrap);
    let v1 = v1_trap.location().unwrap();
    assert_eq!(
        source_expression(v1.source().unwrap(), URI, CLOSURE_V1),
        "14 / divisor"
    );

    let replacement = session
        .check_file_replacement(&checked, URI.into(), CLOSURE_V2.into(), &cancel)
        .unwrap();
    let successor = prepare(&replacement, &lowering).unwrap();
    assert!(
        !successor
            .program()
            .functions
            .iter()
            .any(|body| body.identity == helper)
    );
    let current_pc = opcode_pc(&successor, "current", Opcode::NumericBinary);
    opcode_pc(&successor, "invoke", Opcode::CallClosure);
    editor(&checked, &lowering)(&program, CLOSURE_V2);

    let before = actor.jit_entries();
    // A stale getter adds 17. A stale choose followed by the new
    // getter adds 1. Only the adopted pair leaves the divisor zero.
    let Err(error) = actor.call_with_cancel(invoke, (0,), &cancel) else {
        panic!("the retained closure did not reach the current trap");
    };
    assert_eq!(
        actor.jit_entries() - before,
        counted_entries(4, 7),
        "the reference return, getter and division can all bypass Runtime"
    );
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), "integer division by zero");
    let v2 = error.location().unwrap();
    assert_eq!(v2.function(), v1.function());
    assert_ne!(v2.image_id(), v1.image_id());
    assert_eq!(v2.epoch(), v1.epoch() + 1);
    assert_eq!(v2.word_pc(), current_pc);
    assert_eq!(
        source_expression(v2.source().unwrap(), URI, CLOSURE_V2),
        "91 / divisor"
    );

    // The retained v1 helper called the current hash method with the captured
    // salt. Its write must survive the subsequent trap in current().
    let marker = actor.run_entry_with_cancel(&cancel).unwrap();
    let failure = actor.entry_failure(&marker).unwrap().expect("v2 hash");
    assert_eq!(failure.payload.scalar::<i32>(), Some(117));

    let retained = actor.call_with_cancel(invoke, (1,), &cancel).unwrap();
    assert!(ptr::eq(
        actor.borrow(&first).unwrap(),
        actor.borrow(&retained).unwrap()
    ));
    actor.call_with_cancel(save, (29,), &cancel).unwrap();
    let fresh = actor.call_with_cancel(invoke, (1,), &cancel).unwrap();
    assert_eq!(actor.borrow(&fresh).unwrap(), "fresh-v2");

    // Only the peer still reaches the old callback. Adopt v2 before GC.
    assert_eq!(peer.call_with_cancel(current, (1,), &cancel).unwrap(), 91);
    // Each second string forces collection since both exceed half the quota.
    // Reclaim v1 in the first actor before marking the peer's v1 instance.
    let text = "x".repeat(5000);
    for runtime in [&mut actor, &mut peer] {
        drop(runtime.root_string_with_cancel(&text, &cancel).unwrap());
        drop(runtime.root_string_with_cancel(&text, &cancel).unwrap());
    }
    let retained = peer.call_with_cancel(invoke, (1,), &cancel).unwrap();
    assert_eq!(peer.borrow(&retained).unwrap(), "retained-v1");
    let marker = peer.run_entry_with_cancel(&cancel).unwrap();
    let failure = peer.entry_failure(&marker).unwrap().expect("peer v2 hash");
    assert_eq!(failure.payload.scalar::<i32>(), Some(141));
    let fresh = actor.call_with_cancel(invoke, (1,), &cancel).unwrap();
    assert_eq!(actor.borrow(&fresh).unwrap(), "fresh-v2");
}

#[test]
fn jit_cold_static_store_preserves_its_pre_evaluated_root_and_poison_is_sticky() {
    const URI: &str = "memory:///j05-statics.kgr";
    let cancel = CancellationToken::default();
    let product = compile(URI, STATICS, &cancel);
    opcode_pc(&product, "read_number", Opcode::LoadStaticScalar);
    // Source assignment touches the static before commit. The fixture has
    // already computed its replacement before this cold load.
    assert!(
        opcode_pc(&product, "store_items", Opcode::LoadStaticRef)
            < opcode_pc(&product, "store_items", Opcode::StoreStaticRef)
    );
    opcode_pc(&product, "read_items", Opcode::LoadStaticRef);
    opcode_pc(&product, "churn", Opcode::ArrayRepeatScalar);
    let divide_pc = instructions(&product, "fail")
        .iter()
        .rfind(|op| op.opcode == Opcode::NumericBinary)
        .unwrap()
        .start_pc;
    let poisoned_pc = opcode_pc(&product, "read_broken", Opcode::LoadStaticScalar);
    let program = link_jit(product, &cancel);
    let number = program.bind::<(), i32>("read_number").unwrap();
    let store = program.bind::<(), ()>("store_items").unwrap();
    let items = program.bind::<(), i32>("read_items").unwrap();
    let broken = program.bind::<(), i32>("read_broken").unwrap();
    let order = program.bind::<(), i32>("order").unwrap();
    let churn = program.bind::<(i32,), i32>("churn").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    });
    assert_eq!(
        actor.call_with_cancel(order, (), &cancel).unwrap(),
        0,
        "initializers stay cold"
    );

    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(number, (), &cancel).unwrap(), 1);
    assert_eq!(
        actor.jit_entries() - before,
        counted_entries(2, 3),
        "reader, initializer and private note"
    );
    let before = actor.jit_entries();
    actor.call_with_cancel(store, (), &cancel).unwrap();
    assert_eq!(
        actor.jit_entries() - before,
        counted_entries(2, 6),
        "store, RHS note, initializer, make_items, its note and churn"
    );
    assert_eq!(
        actor.call_with_cancel(order, (), &cancel).unwrap(),
        123,
        "RHS ran once before initialization"
    );

    // Each churn loop allocates far more than the heap limit. During the
    // initializer the pending RHS is a frame root; here only the static roots it.
    assert_eq!(actor.call_with_cancel(churn, (7,), &cancel).unwrap(), 1792);
    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(number, (), &cancel).unwrap(), 1);
    assert_eq!(actor.call_with_cancel(items, (), &cancel).unwrap(), 12);
    assert_eq!(
        actor.jit_entries() - before,
        2,
        "warm reads did not rerun recipes"
    );
    assert_eq!(actor.call_with_cancel(order, (), &cancel).unwrap(), 123);

    let before = actor.jit_entries();
    let first = actor.call_with_cancel(broken, (), &cancel).unwrap_err();
    assert_eq!(
        actor.jit_entries() - before,
        counted_entries(2, 4),
        "reader, initializer, fail and note"
    );
    assert_eq!(first.kind(), RuntimeErrorKind::ScriptTrap);
    let site = first.location().unwrap();
    assert_eq!(site.function().declaration.name(), Some("fail"));
    assert_eq!(site.word_pc(), divide_pc);
    assert_eq!(
        source_expression(site.source().unwrap(), URI, STATICS),
        "100 / (tag % 2)"
    );
    assert_eq!(actor.call(order, ()).unwrap(), 1234);
    let before = actor.jit_entries();
    let retry = actor.call_with_cancel(broken, (), &cancel).unwrap_err();
    assert_eq!(
        actor.jit_entries() - before,
        1,
        "poisoned load never reentered the initializer"
    );
    assert_eq!(retry.kind(), RuntimeErrorKind::EngineFault);
    assert!(
        retry
            .to_string()
            .contains("failed initialization: integer division by zero"),
        "{retry}"
    );
    let site = retry.location().unwrap();
    assert_eq!(site.function().declaration.name(), Some("read_broken"));
    assert_eq!(site.word_pc(), poisoned_pc);
    assert_eq!(
        source_expression(site.source().unwrap(), URI, STATICS),
        "BROKEN"
    );
    assert_eq!(actor.call_with_cancel(order, (), &cancel).unwrap(), 1234);
    assert_eq!(actor.call_with_cancel(items, (), &cancel).unwrap(), 12);
}

fn check_mixed_receivers(
    retained: &mut Runtime,
    fresh: &mut Runtime,
    mixed: TypedFunc<(bool, f64), f64>,
    cancel: &CancellationToken,
) {
    // The same call site switches receiver banks. The Weight argument
    // and floating-point scale keep their own positions on both routes.
    retained.start_backend_observation();
    assert_eq!(
        retained
            .call_with_cancel(mixed, (true, 0.5), cancel)
            .unwrap(),
        -0.75
    );
    let counts = retained.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 2, 0));
    assert_eq!(
        fresh.call_with_cancel(mixed, (true, 0.5), cancel).unwrap(),
        999.25
    );
    let entries = |runtime: &mut Runtime, scalar, expected| {
        let before = runtime.jit_entries();
        assert_eq!(
            runtime
                .call_with_cancel(mixed, (scalar, 0.5), cancel)
                .unwrap(),
            expected
        );
        runtime.jit_entries() - before
    };
    assert_eq!(
        [
            entries(retained, false, -0.5),
            entries(retained, true, -0.75),
            entries(fresh, true, 999.25),
        ],
        [counted_entries(2, 3); 3]
    );
}

#[test]
fn interface_substitution_requires_current_equivalent_methods_after_reload() {
    const URI: &str = "memory:///uniform-interface.kgr";
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/uniform-interface.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(URI, SOURCE))
        .unwrap();
    let lowering = release_lowering(&cancel);
    let product = prepare(&checked, &lowering).unwrap();
    let pc = opcode_pc(&product, "selected", Opcode::CallInterface);
    let limits = scratch_for(&product, &["selected"]);
    let program = link_jit(product, &cancel).into_shared();
    let selected = program.bind::<(bool,), i32>("selected").unwrap();
    let reread = program.bind::<(bool,), i32>("reread").unwrap();
    let saved = program.bind::<(), i32>("saved").unwrap();
    let mixed = program.bind::<(bool, f64), f64>("mixed").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(
        actor.call_with_cancel(mixed, (true, 0.5), &cancel).unwrap(),
        3.25
    );
    assert_eq!(actor.call_with_cancel(saved, (), &cancel).unwrap(), 41);
    // Reloadable closure and interface targets retain physical entries.
    warm_inline_call(&mut actor, saved, &cancel, "saved", 41, 3);
    let entries = counted_entries(1, 3);
    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(saved, (), &cancel).unwrap(), 41);
    assert_eq!(actor.jit_entries() - before, entries);

    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor.call_with_cancel(selected, (true,), &cancel).unwrap(),
        41
    );
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 2, 0));
    let before = actor.jit_entries();
    assert_eq!(
        actor.call_with_cancel(selected, (false,), &cancel).unwrap(),
        19
    );
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));

    // The interface box is immutable. Its receiver can change through an alias.
    assert_eq!(actor.call_with_cancel(reread, (true,), &cancel).unwrap(), 0);
    let before = actor.jit_entries();
    assert_eq!(
        actor.call_with_cancel(reread, (false,), &cancel).unwrap(),
        24
    );
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 3));

    let mut shallow = program.runtime(limits);
    shallow.set_public_jit_entries(true);
    shallow.start_backend_observation();
    let error = shallow
        .call_with_cancel(selected, (false,), &cancel)
        .unwrap_err();
    shallow.set_public_jit_entries(false);
    assert_eq!(shallow.take_backend_observation().unwrap().jit, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(error.location().unwrap().word_pc(), pc);
    assert_eq!(shallow.call(selected, (false,)).unwrap(), 19);
    assert_eq!(shallow.jit_entries(), counted_entries(2, 3));

    let mut publish = editor(&checked, &lowering);
    // Change the field ordinal and the closure body independently.
    // Only closures created after publication add the new offset.
    let changed = SOURCE
        .replacen("self.left", "self.right", 1)
        .replace("|| value.read()", "|| value.read() + 1000")
        .replace("self + input", "self - input")
        .replace(
            "receiver.mix(input, scale)",
            "receiver.mix(input, scale) + 1000.0f64",
        );
    publish(&program, &changed);
    for (first, expected) in [(false, 19), (true, 73)] {
        let before = actor.jit_entries();
        assert_eq!(
            actor.call_with_cancel(selected, (first,), &cancel).unwrap(),
            expected
        );
        assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
    }
    assert_eq!(
        actor.call_with_cancel(reread, (false,), &cancel).unwrap(),
        0
    );
    // The installed wrapper cannot use its old guard for a new
    // closure. Both callables dispatch to the adopted method.
    let mut fresh = program.runtime(Default::default());
    assert_eq!(fresh.call_with_cancel(saved, (), &cancel).unwrap(), 1073);
    for (runtime, expected) in [(&mut actor, 73), (&mut fresh, 1073)] {
        warm_inline_call(runtime, saved, &cancel, "saved", expected, 3);
        let before = runtime.jit_entries();
        assert_eq!(
            runtime.call_with_cancel(saved, (), &cancel).unwrap(),
            expected
        );
        assert_eq!(runtime.jit_entries() - before, counted_entries(2, 3));
    }

    check_mixed_receivers(&mut actor, &mut fresh, mixed, &cancel);

    // The retained closure's interface call must report the adopted
    // method's fault, even when the method has no physical frame.
    // Both actors still own their original receiver at 41. Each call
    // commits the increment before the division. A retry after a fault
    // distinguishes a lost write or replay from exactly one commit.
    let division = "self.right / (self.left - 42)";
    let failing = changed.replace("self.right", &format!("self.left += 1; {division}"));
    publish(&program, &failing);
    fresh.set_public_jit_entries(true);
    fresh.start_backend_observation();
    let observed = fresh.call_with_cancel(saved, (), &cancel).unwrap_err();
    fresh.set_public_jit_entries(false);
    assert_eq!(fresh.take_backend_observation().unwrap().jit, 3);
    let expected = observed.location().unwrap();
    let before = actor.jit_entries();
    let error = actor.call_with_cancel(saved, (), &cancel).unwrap_err();
    assert_eq!(actor.jit_entries() - before, counted_entries(2, 3));
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), "integer division by zero");
    let at = error.location().unwrap();
    assert_eq!(at.function(), expected.function());
    assert_eq!(at.image_id(), expected.image_id());
    assert_eq!(at.word_pc(), expected.word_pc());
    assert_eq!(
        source_expression(at.source().unwrap(), URI, &failing),
        division
    );
    assert_eq!(actor.call(saved, ()).unwrap(), 73);
    assert_eq!(fresh.call(saved, ()).unwrap(), 1073);
}

#[test]
fn j05_dynamic_and_string_micro_workloads_take_the_jit_path() {
    let cancel = CancellationToken::default();
    let engine = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager).unwrap();
    for (uri, text, cases) in [
        (
            "memory:///j05-dynamic.kgr",
            DYNAMIC,
            &[
                ("interface_poly", 61, Some(32), counted_entries(1, 32)),
                ("closure_stateless", 31, Some(32), 1),
                ("closure_captured_read", 31, Some(32), 1),
                ("closure_captured_cell", 31, Some(32), 1),
            ][..],
        ),
        (
            "memory:///j05-values.kgr",
            VALUES,
            &[
                ("string_eq_equal_distinct", 31, None, counted_entries(1, 2)),
                ("string_concat", 2532, None, 1),
            ][..],
        ),
    ] {
        // The benchmark gets comparison traits from the Std prelude.
        let source = format!(
            "use core::cmp::PartialOrd;\n{}",
            text.replace("__N__", "31")
        );
        let product = compile(uri, &source, &cancel);
        let program = engine.link(product, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        for &(name, value, public, entries) in cases {
            let function = program.bind::<(), i32>(name).unwrap();
            if let Some(public) = public {
                warm_inline_call(&mut actor, function, &cancel, name, value, public);
            }
            let before = actor.jit_entries();
            assert_eq!(
                actor.call_with_cancel(function, (), &cancel).unwrap(),
                value,
                "{name}"
            );
            assert_eq!(actor.jit_entries() - before, entries, "{name}");
        }
    }
}

#[cfg(feature = "stdlib")]
#[test]
fn j05_unchanged_source_forms_stage_native_calls_and_hot_effects() {
    const FORMS: &str = include_str!("../../../../benchmarks/suites/matched/source_forms.kgr");
    const NUMERIC: &str =
        include_str!("../../../../benchmarks/suites/matched/source_forms_numeric.kgr");
    const N: usize = 5000;

    struct NativeStep;

    impl NativeFn for NativeStep {
        type Args = (i32,);
        type Output = i32;

        fn call(_: &mut NativeCtx<'_, '_>, (state,): (i32,)) -> Result<i32, NativeFault> {
            state
                .checked_mul(3)
                .and_then(|value| value.checked_add(7))
                .map(|value| value % 251)
                .ok_or(NativeFault::Failed("checked scalar recurrence"))
        }
    }

    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::new("bench", ["numeric"]).unwrap();
    let contract = ExecutableModule {
        native_declarations: vec![native_declaration(
            &owner,
            "native_step",
            &[("state", i32::ty())],
            None,
        )],
        identity: owner,
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let product = compile_with_provider(
        SourceSession::standard(None, &cancel).unwrap(),
        (&contract, NUMERIC),
        ("memory:///j05-source-forms.kgr", FORMS),
        &cancel,
    );
    opcode_pc(&product, "native_call", Opcode::CallNative);
    opcode_pc(&product, "byte_state", Opcode::ArrayGetScalar);
    opcode_pc(&product, "byte_state", Opcode::ArraySetScalar);
    let (engine, ()) = HostPackage::install_with_providers(
        portable::installation(
            portable::InstallationOptions {
                output: Some(io::bindings(|_, _| Ok(()))),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap(),
        slice::from_ref(&contract),
        &cancel,
        |package| {
            package.bind_native(
                &contract.native_declarations[0].declaration,
                typed::<NativeStep>(),
            )
        },
    )
    .unwrap();
    let program = with_jit(engine, JitMode::Eager)
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let mut actor = program.runtime(Default::default());

    let (mut state, mut byte, mut sum, mut byte_sum) = (1, 1_u8, 0, 0);
    let mut memory = [0_u8; 256];
    for i in 0..N {
        state = (state * 3 + 7) % 251;
        sum += state;
        byte = byte.wrapping_mul(13).wrapping_add(17) ^ (byte >> 3);
        let slot = &mut memory[i % 256];
        *slot = slot.wrapping_add(byte);
        byte_sum += i32::from(*slot);
    }
    // host_callback in this fixture calls the same NativeStep as native_call;
    // genuine Host reentry is exercised separately through HostCtx above.
    for (name, expected, entries) in [
        ("native_call", sum, 1),
        ("byte_state", byte_sum, 1),
        ("interface", sum, 5001),
        ("capture_cell", sum, 5001),
        ("string_constants", 325_000, 1),
        ("string_calls", 325_000, 5001),
    ] {
        let function = program.bind::<(), i32>(name).unwrap();
        let entries = if matches!(name, "interface" | "string_calls" | "capture_cell") {
            warm_inline_call(&mut actor, function, &cancel, name, expected, entries);
            // The installed implementation and the capture are both exact.
            1
        } else {
            entries
        };
        let before = actor.jit_entries();
        assert_eq!(
            actor.call_with_cancel(function, (), &cancel).unwrap(),
            expected,
            "{name}"
        );
        assert_eq!(actor.jit_entries() - before, entries, "{name}");
    }
}

#[test]
fn literal_free_wrapper_cannot_lend_the_outer_modules_table_to_its_leaf() {
    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/embedding/jit/module-literals.kgr");
    let product = compile("memory:///module-literals.kgr", source, &cancel);
    opcode_pc(&product, "select", Opcode::CallDirect);
    let program = link_jit(product, &cancel);
    let select = program.bind::<(bool, bool), StringRoot>("select").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    // Visit the private wrapper and leaf both before and after the local literal.
    for (local, expected) in [(false, "inner"), (true, "outer"), (false, "inner")] {
        let before = actor.jit_entries();
        actor.start_backend_observation();
        let result = actor
            .call_with_cancel(select, (local, false), &cancel)
            .unwrap();
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
        assert_eq!(
            actor.jit_entries() - before,
            counted_entries(1, if local { 1 } else { 3 })
        );
        assert_eq!(actor.borrow(&result).unwrap(), expected);
    }
    let writes = program.bind::<(), i32>("writes").unwrap();
    let Err(error) = actor.call(select, (false, true)) else {
        panic!("expected inner panic")
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptPanic);
    assert!(error.to_string().contains("inner panic"), "{error}");
    assert!(
        source_expression(
            error.location().unwrap().source().unwrap(),
            "memory:///module-literals.kgr",
            source
        )
        .contains("panic")
    );
    assert_eq!(actor.call(writes, ()).unwrap(), 1);
}
