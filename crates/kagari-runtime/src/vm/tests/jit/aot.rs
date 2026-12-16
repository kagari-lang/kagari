use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::{CallPolicy, project},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    abi::{native_call::JIT_STATUS_OK, representation::ValueType},
    exec_types::GeneratedEntry,
    ids::FunctionRef,
    jit::{
        Home::Scalar, JitBlock, JitEntry, JitEntryFn, JitImage, JitInstruction, JitSlot, JitVmCtx,
        NativeSsa, ScalarTerminator,
    },
    native_bundle::UpdateMode,
};

use crate::{
    code::{Bindings, LinkError, StagedProgram, aot::AotAdmissionError},
    compact::{
        DriveStatus, Engine,
        jit::{BackendCounts, JitPreparation},
    },
    vm::{Argument, Fault, RuntimeLimits, SharedProgram, Value, Vm, tests::compile_draft},
};

use super::{CANCEL_AT_RETURN, SHIM_STACK_BYTES, ScalarShim, StaticCode, jit_exclusion_fixture};

const URI: &str = "compact-kernel-aot.kgr";
const BEFORE: &str = include_str!("../../../../tests/fixtures/compact-kernel-aot-v1.kgr");
const AFTER: &str = include_str!("../../../../tests/fixtures/compact-kernel-aot-v2.kgr");

const RETURN_PC: usize = 1;

unsafe extern "C" fn constant<const BITS: u64>(
    ctx: *mut JitVmCtx,
    _: *const u64,
    out: *mut u64,
) -> i32 {
    // SAFETY: this context is live and belongs to the admitted constant body.
    let ctx = unsafe { &mut *ctx };
    if let Some(cancel) = CANCEL_AT_RETURN.with(std::cell::Cell::take) {
        cancel.cancel();
    }
    // SAFETY: Runtime supplied a writable, disjoint scalar return slot.
    unsafe { out.write(BITS) };
    ctx.return_pc = RETURN_PC;
    JIT_STATUS_OK
}

fn image(
    product: &VerifiedCompactProgram,
    owner: Arc<StaticCode>,
    include_entry: bool,
) -> JitImage {
    let cancel = CancellationToken::default();
    let mut entries: Vec<_> = (0..product.program().functions.len())
        .map(|_| None)
        .collect();
    for (index, body) in product.program().functions.iter().enumerate() {
        let (bits, entry): (_, JitEntryFn) =
            match (body.identity.declaration.name(), &body.identity.generated) {
                (Some("main"), None) if include_entry => (42, constant::<42>),
                (Some("other"), None) => (7, constant::<7>),
                (_, Some(generated))
                    if matches!(generated.as_ref(), GeneratedEntry::Closure { .. }) =>
                {
                    (11, constant::<11>)
                }
                _ => continue,
            };
        let projected = project(
            product,
            FunctionRef::new(index),
            CallPolicy::Canonical,
            &cancel,
        )
        .unwrap()
        .unwrap();
        assert_eq!((projected.param_count, projected.outgoing_scalars), (0, 0));
        assert_eq!((projected.ref_count, projected.outgoing_refs), (0, 0));
        assert!(projected.refs.is_empty());
        assert_eq!(projected.slots, [ValueType::I32]);
        assert_eq!(
            projected.ssa,
            NativeSsa {
                homes: Box::new([Scalar(0)]),
                ..NativeSsa::default()
            }
        );
        assert_eq!(
            projected.blocks,
            [JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![JitInstruction::Constant { dst: 0, bits }],
                terminator: ScalarTerminator::Return {
                    pc: RETURN_PC,
                    value: JitSlot::Scalar(0)
                },
            }]
        );
        // SAFETY: the assertion checks this shim's complete projection and its return PC.
        entries[index] = Some(unsafe { JitEntry::new(entry, SHIM_STACK_BYTES, 0) });
    }
    // SAFETY: every populated entry is checked against the body at its index.
    unsafe { JitImage::new(entries, owner) }
}

#[test]
fn aot_required_mount_checks_the_exact_entry_and_rejects_raw_updates() {
    let cancel = CancellationToken::default();
    let unrelated_jit = Arc::new(ScalarShim::new(FunctionRef::new(0), SHIM_STACK_BYTES));
    let engine = Engine::default()
        .with_jit(unrelated_jit)
        .require_jit_entry();
    let product =
        || VerifiedCompactProgram::new(compile_draft(URI, BEFORE, &cancel), &cancel).unwrap();
    let verified = product();
    let expected = verified.program().functions.len();
    // SAFETY: this image contains no machine code; Runtime must reject its table.
    let wrong_size = unsafe { JitImage::new(Vec::new(), Arc::new(StaticCode)) };
    assert!(
        matches!(unsafe { engine.link_aot(verified, wrong_size, UpdateMode::Reloadable, false, &cancel) },
        Err(AotAdmissionError::BodyTableSize { expected: count, actual: 0 }) if count == expected)
    );

    let verified = product();
    let owner = Arc::new(StaticCode);
    let rejected = Arc::downgrade(&owner);
    let no_main = image(&verified, owner, false);
    // SAFETY: `image` checks the populated entries against this exact seal.
    assert!(matches!(
        unsafe { engine.link_aot(verified, no_main, UpdateMode::Reloadable, true, &cancel) },
        Err(AotAdmissionError::WrongEntry)
    ));
    assert!(rejected.upgrade().is_none());

    let verified = product();
    let native = image(&verified, Arc::new(StaticCode), true);
    // SAFETY: `image` checks the populated entries against this exact seal.
    let program =
        unsafe { engine.link_aot(verified, native, UpdateMode::Reloadable, true, &cancel) }
            .unwrap()
            .into_shared();
    let named = program.bind::<(), i32>("other").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    actor.start_backend_observation();
    assert!(
        matches!(actor.start_entry(&cancel), Err(error) if matches!(error.fault, Fault::RequiredAotSchedulerEntry))
    );
    assert_eq!(actor.call_with_cancel(named, (), &cancel).unwrap(), 7);

    let interrupted = CancellationToken::default();
    CANCEL_AT_RETURN.with(|slot| slot.set(Some(interrupted.clone())));
    assert_eq!(
        actor.run_entry(&interrupted).unwrap().scalar::<i32>(),
        Some(42)
    );
    assert!(
        interrupted.check().is_err(),
        "return must not poll cancellation"
    );

    assert!(matches!(
        program.prepare_update(compile_draft(URI, AFTER, &cancel), &cancel),
        Err(LinkError::RequiredAotUpdate)
    ));
    assert!(matches!(
        program.prepare_update_with::<LinkError>(&cancel, |_, _| panic!(
            "required AOT cannot stage a raw successor"
        )),
        Err(LinkError::RequiredAotUpdate)
    ));
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
    assert_eq!((actor.jit_entries(), actor.aot_entries()), (0, 3));
    assert_eq!(
        actor.take_backend_observation(),
        Some(BackendCounts {
            aot: 3,
            ..BackendCounts::default()
        })
    );
    assert_eq!(actor.take_backend_observation(), None);
}

#[test]
fn aot_fallback_scheduler_interprets_each_entered_frame() {
    let cancel = CancellationToken::default();
    let (draft, leaf) = jit_exclusion_fixture(37);
    let verified = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let bodies: Vec<_> = (0..verified.program().functions.len())
        .map(|i| {
            project(
                &verified,
                FunctionRef::new(i),
                CallPolicy::Canonical,
                &cancel,
            )
            .unwrap()
        })
        .collect();
    let native = ScalarShim::new(leaf, SHIM_STACK_BYTES)
        .prepare(&bodies, &cancel)
        .unwrap();
    // SAFETY: the shim verified the exact projected leaf, and main has no machine entry.
    let program =
        unsafe { Engine::default().link_aot(verified, native, UpdateMode::Static, false, &cancel) }
            .unwrap()
            .into_shared();
    assert!(matches!(
        program.prepare_update_with::<LinkError>(&cancel, |_, _| panic!(
            "static update acquired input"
        )),
        Err(LinkError::StaticAotUpdate)
    ));
    assert!(matches!(
        program.prepare_update(compile_draft(URI, AFTER, &cancel), &cancel),
        Err(LinkError::StaticAotUpdate)
    ));
    let mut actor = program.runtime(RuntimeLimits::default());
    actor.start_backend_observation();
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(37));
    assert_eq!(
        actor.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 1,
            jit: 0,
            aot: 1
        })
    );

    actor.start_backend_observation();
    let task = actor.start_entry(&cancel).unwrap();
    assert_eq!(
        actor.take_backend_observation(),
        Some(BackendCounts::default())
    );

    actor.start_backend_observation();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(
        task.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(37)
    );
    assert_eq!(
        actor.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 2,
            ..BackendCounts::default()
        })
    );
    assert_eq!((actor.jit_entries(), actor.aot_entries()), (0, 1));
}

#[test]
fn aot_fallback_successor_uses_old_code_only_for_a_real_retained_closure() {
    let cancel = CancellationToken::default();
    let product =
        VerifiedCompactProgram::new(compile_draft(URI, BEFORE, &cancel), &cancel).unwrap();
    let owner = Arc::new(StaticCode);
    let retired = Arc::downgrade(&owner);
    let native = image(&product, owner, false);
    let base = StagedProgram::link_aot(
        product,
        native,
        UpdateMode::Reloadable,
        false,
        Bindings::default(),
        &cancel,
    )
    .unwrap();
    let [make, invoke, other] =
        ["make", "invoke", "other"].map(|name| base.bind_export(name).unwrap());
    let publication = Arc::new(SharedProgram::new(base));
    let mut vm = Vm::actor(publication.clone(), RuntimeLimits::default());
    let Value::Ref(old_closure) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected a closure root")
    };
    let successor = publication
        .prepare(&cancel, |_| Ok(compile_draft(URI, AFTER, &cancel)))
        .unwrap();
    publication.publish(successor).unwrap();

    vm.start_backend_observation();
    assert!(matches!(
        vm.run_named(&other, &[], &cancel).unwrap(),
        Value::Scalar(9)
    ));
    assert!(
        retired.upgrade().is_some(),
        "the closure owns the retired AOT lease"
    );
    assert!(matches!(
        vm.run_named(&invoke, &[Argument::Ref(&old_closure)], &cancel)
            .unwrap(),
        Value::Scalar(11)
    ));
    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 2,
            jit: 0,
            aot: 1
        })
    );
    let Value::Ref(current_closure) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected a replacement closure root")
    };
    assert!(matches!(
        vm.run_named(&invoke, &[Argument::Ref(&current_closure)], &cancel)
            .unwrap(),
        Value::Scalar(12)
    ));
    assert_eq!(vm.aot_entries(), 1);
    drop(old_closure);
    // SAFETY: the VM is idle and the replacement closure remains rooted.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert!(retired.upgrade().is_none());
}
