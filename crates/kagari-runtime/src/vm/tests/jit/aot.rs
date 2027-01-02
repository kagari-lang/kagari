use std::{collections::HashSet, ptr, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::project,
    patch::{Function, Part, Patch},
    program::contract::{BodyRole, ExportTarget},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    abi::{native_call::JIT_STATUS_OK, representation::ValueType},
    ids::FunctionRef,
    jit::{
        CallArgs, DirectCall, Home::Scalar, JitBlock, JitEntry, JitEntryFn, JitImage,
        JitInstruction, JitSlot, JitTargets, JitVmCtx, NativeSsa, ScalarSnapshot, ScalarTerminator,
    },
    native_bundle::{ReloadScope, UpdateMode},
};

use crate::compact::patch::Error;
use crate::{
    code::{Bindings, LinkError, Published, aot::AotAdmissionError, patch::Binary},
    compact::{
        DriveStatus, Engine,
        jit::{BackendCounts, JitMode, JitPreparation},
    },
    vm::{
        Argument, Fault, RuntimeLimits, SharedProgram, Value, Vm,
        tests::{compile_draft, function},
    },
};

use super::{CANCEL_AT_RETURN, SHIM_STACK_BYTES, ScalarShim, StaticCode, jit_exclusion_fixture};

const URI: &str = "compact-kernel-aot.kgr";
const BEFORE: &str = include_str!("../../../../tests/fixtures/compact-kernel-aot-v1.kgr");
const AFTER: &str = include_str!("../../../../tests/fixtures/compact-kernel-aot-v2.kgr");

const RETURN_PC: usize = 1;
const CALL_RETURN_PC: usize = 2;

fn product(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let source = BEFORE.replace("|| 11", "|| other()");
    VerifiedCompactProgram::new(compile_draft(URI, &source, cancel), cancel).unwrap()
}

unsafe extern "C" fn call_other(ctx: *mut JitVmCtx, _: *const u64, out: *mut u64) -> i32 {
    // SAFETY: the projected closure calls other() at PC zero. No arguments
    // need staging, and the scalar result goes straight to its return slot.
    let ctx = unsafe { &mut *ctx };
    let status = unsafe { (ctx.call)(ctx.runtime, 0, ptr::null(), out) };
    if status == JIT_STATUS_OK {
        ctx.return_pc = CALL_RETURN_PC;
    }
    status
}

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
    checked_image::<42, 7>(product, owner, include_entry, &cancel)
}

fn checked_image<const MAIN: u64, const OTHER: u64>(
    product: &VerifiedCompactProgram,
    owner: Arc<StaticCode>,
    include_entry: bool,
    cancel: &CancellationToken,
) -> JitImage {
    let mut entries: Vec<_> = (0..product.program().functions.len())
        .map(|_| None)
        .collect();
    for (index, body) in product.program().functions.iter().enumerate() {
        let (bits, entry): (_, JitEntryFn) = match (body.identity.declaration.name(), body.role) {
            (Some("main"), BodyRole::Ordinary) if include_entry => (Some(MAIN), constant::<MAIN>),
            (Some("other"), BodyRole::Ordinary) => (Some(OTHER), constant::<OTHER>),
            (_, BodyRole::Captured) => (None, call_other),
            _ => continue,
        };
        let projected = project(product, FunctionRef::new(index), cancel).unwrap();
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
        let (instruction, pc) = if let Some(bits) = bits {
            (JitInstruction::Constant { dst: 0, bits }, RETURN_PC)
        } else {
            (
                JitInstruction::Direct(Box::new(DirectCall {
                    pc: 0,
                    target: function(product, "other").0.index(),
                    result: JitSlot::Scalar(0),
                    slot: None,
                    scalar_receiver: false,
                    captures: None,
                    args: CallArgs {
                        scalars: ScalarSnapshot {
                            base: 1,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                })),
                CALL_RETURN_PC,
            )
        };
        assert_eq!(
            projected.blocks,
            [JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![instruction],
                terminator: ScalarTerminator::Return {
                    pc,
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
    // Invalid for ordinary links, but AOT uses only the mount's entry policy.
    let engine = Engine::default()
        .with_jit(JitMode::Tiered, unrelated_jit.clone())
        .require_jit_entry();
    let verified = product(&cancel);
    let expected = verified.program().functions.len();
    // SAFETY: this image contains no machine code; Runtime must reject its table.
    let wrong_size = unsafe { JitImage::new(Vec::new(), Arc::new(StaticCode)) };
    assert!(
        matches!(unsafe { engine.link_aot(verified, wrong_size, UpdateMode::Reloadable, Default::default(), false, &cancel) },
        Err(AotAdmissionError::BodyTableSize { expected: count, actual: 0 }) if count == expected)
    );

    let verified = product(&cancel);
    let owner = Arc::new(StaticCode);
    let rejected = Arc::downgrade(&owner);
    let no_main = image(&verified, owner, false);
    // SAFETY: `image` checks the populated entries against this exact seal.
    assert!(matches!(
        unsafe {
            engine.link_aot(
                verified,
                no_main,
                UpdateMode::Reloadable,
                Default::default(),
                true,
                &cancel,
            )
        },
        Err(AotAdmissionError::WrongEntry)
    ));
    assert!(rejected.upgrade().is_none());

    let verified = product(&cancel);
    let native = image(&verified, Arc::new(StaticCode), true);
    // SAFETY: `image` checks the populated entries against this exact seal.
    let program = unsafe {
        engine.link_aot(
            verified,
            native,
            UpdateMode::Reloadable,
            Default::default(),
            true,
            &cancel,
        )
    }
    .unwrap()
    .into_shared();
    assert_eq!(Arc::strong_count(&unrelated_jit), 2);
    let named = program.bind::<(), i32>("other").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    actor.start_backend_observation();
    for admission in [actor.start_entry(), actor.start_entry_with_cancel(&cancel)] {
        assert!(
            matches!(admission, Err(error) if matches!(error.fault, Fault::RequiredAotSchedulerEntry))
        );
    }
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(actor.call_with_cancel(named, (), &cancel).unwrap(), 7);

    let interrupted = CancellationToken::default();
    CANCEL_AT_RETURN.with(|slot| slot.set(Some(interrupted.clone())));
    assert_eq!(
        actor
            .run_entry_with_cancel(&interrupted)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
    assert!(
        interrupted.check().is_err(),
        "return must not poll cancellation"
    );

    assert!(program.patch_predecessor().is_some());
    assert!(matches!(
        program
            .patch_base()
            .prepare_bytes(&[], &HashSet::new(), &cancel),
        Err(Error::Link(LinkError::RequiredAotUpdate))
    ));
    assert!(
        matches!(actor.start_entry_with_cancel(&interrupted), Err(error) if matches!(error.fault, Fault::Cancelled))
    );
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(42));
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
        .map(|i| Some(project(&verified, FunctionRef::new(i), &cancel).unwrap()))
        .collect();
    let native = ScalarShim::new(leaf, SHIM_STACK_BYTES)
        .prepare(&bodies, JitTargets::Eager(bodies.len()), &cancel)
        .unwrap();
    // SAFETY: the shim verified the exact projected leaf, and main has no machine entry.
    let program = unsafe {
        Engine::default().link_aot(
            verified,
            native,
            UpdateMode::Static,
            Default::default(),
            false,
            &cancel,
        )
    }
    .unwrap()
    .into_shared();
    assert!(program.patch_predecessor().is_none());
    assert!(matches!(
        program
            .patch_base()
            .prepare_bytes(&[], &HashSet::new(), &cancel),
        Err(Error::Link(LinkError::StaticAotUpdate))
    ));
    let mut actor = program.runtime(RuntimeLimits::default());
    actor.start_backend_observation();
    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(37)
    );
    assert_eq!(
        actor.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 1,
            jit: 0,
            aot: 1
        })
    );

    actor.start_backend_observation();
    let task = actor.start_entry_with_cancel(&cancel).unwrap();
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
fn aot_fallback_patch_keeps_the_retained_closure_calling_the_current_slot() {
    let cancel = CancellationToken::default();
    let verified = product(&cancel);
    let owner = Arc::new(StaticCode);
    let retired = Arc::downgrade(&owner);
    let native = image(&verified, owner, false);
    let base = Published::link_aot(
        verified,
        native,
        UpdateMode::Reloadable,
        Default::default(),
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
    let mut draft = compile_draft(URI, AFTER, &cancel);
    let module = draft.modules.remove(0);
    let mut part = Part::new(module.identity.clone());
    part.module.constants = module.constants;
    let patch = Patch {
        modules: vec![part],
        functions: draft
            .functions
            .into_iter()
            .map(|body| match (body.identity.declaration.name(), body.role) {
                (_, BodyRole::Captured) => Function::Add(body),
                (Some("make" | "other"), _) => Function::Replace(body),
                _ => Function::Reference(body.identity),
            })
            .collect(),
        source_manifest: draft.source_manifest,
        ..Patch::default()
    };
    let fixed = product(&cancel);
    let empty = image(&fixed, Arc::new(StaticCode), true);
    let sealed = Published::link_aot(
        fixed,
        empty,
        UpdateMode::Reloadable,
        ReloadScope(Some(Arc::from([]))),
        false,
        Bindings::default(),
        &cancel,
    )
    .unwrap();
    let successor = {
        let base = publication.committed();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        let allowed = HashSet::from([module.identity.clone()]);
        let denied = Binary {
            base: &sealed,
            owners: &allowed,
        }
        .prepare(&bytes, &cancel);
        assert!(
            matches!(denied,Err(Error::Patch(ref error)) if error.to_string().contains("unauthorized function owner"))
        );
        Binary {
            base: &base,
            owners: &HashSet::from([module.identity]),
        }
        .prepare(&bytes, &cancel)
        .unwrap()
    };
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
        Value::Scalar(9)
    ));
    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 3,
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

fn reordered<const MAIN: u64, const OTHER: u64>(
    reverse: bool,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let source = include_str!("../../../../tests/fixtures/aot-remap.kgr")
        .replace("    7", &format!("    {OTHER}"))
        .replace("42", &MAIN.to_string());
    let mut draft = compile_draft(URI, &source, cancel);
    if reverse {
        assert_eq!(draft.functions.len(), 2);
        draft.functions.swap(0, 1);
        let flip = |id: &mut FunctionRef| *id = FunctionRef::new(1 - id.index());
        flip(draft.entry.as_mut().unwrap());
        for export in &mut draft.modules[0].exports {
            if let ExportTarget::Function(id) = &mut export.target {
                flip(id);
            }
        }
    }
    VerifiedCompactProgram::new(draft, cancel).unwrap()
}

#[test]
fn aot_required_native_successor_remaps_entry_and_preserves_exact_actor_leases() {
    let c = CancellationToken::default();
    let start = |scope| {
        let input = reordered::<42, 7>(false, &c);
        let image = image(&input, Arc::new(StaticCode), true);
        // SAFETY: checked_image confirms every shim against the verified body.
        unsafe { Engine::default().link_aot(input, image, UpdateMode::Reloadable, scope, true, &c) }
            .unwrap()
            .into_shared()
    };
    let program = start(ReloadScope::default());
    let sealed = start(ReloadScope(Some(Arc::from([]))));
    let old = program.patch_predecessor().unwrap();
    let mut actor = program.runtime(Default::default());
    let mut lag = program.fixed_runtime(Default::default());
    let other = program.bind::<(), i32>("other").unwrap();
    let candidate = |include| {
        let input = reordered::<73, 9>(true, &c);
        let owner = Arc::new(StaticCode);
        let lease = Arc::downgrade(&owner);
        let code = checked_image::<73, 9>(&input, owner, include, &c);
        (input, code, lease)
    };
    for (target, required, scope) in [
        (&sealed, true, ReloadScope(Some(Arc::from([])))),
        (&program, false, ReloadScope::default()),
    ] {
        let (input, code, lease) = candidate(required);
        // SAFETY: the verified shims implement the candidate, including its wire permutation.
        let result = unsafe {
            target
                .patch_base()
                .prepare_aot(old, input, code, UpdateMode::Reloadable, scope, &c)
        };
        if required {
            assert!(
                matches!(result,Err(Error::Patch(ref e)) if e.to_string().contains("sealed implementation"))
            );
        } else {
            assert!(matches!(
                result,
                Err(Error::Link(LinkError::InvalidAotSuccessor(
                    "missing required entry"
                )))
            ));
        }
        assert!(lease.upgrade().is_none());
        assert_eq!(target.patch_predecessor(), Some(old));
    }
    let (input, code, lease) = candidate(true);
    // SAFETY: candidate validates this exact wire permutation.
    let change = unsafe {
        program.patch_base().prepare_aot(
            old,
            input,
            code,
            UpdateMode::Reloadable,
            Default::default(),
            &c,
        )
    }
    .unwrap();
    program.publish(change).unwrap();
    assert_eq!(lag.run_entry().unwrap().scalar::<i32>(), Some(42));
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(73));
    assert_eq!(actor.call(other, ()).unwrap(), 9);
    assert_eq!(actor.aot_entries(), 2);
    let input = reordered::<66, 4>(false, &c);
    let code = checked_image::<66, 4>(&input, Arc::new(StaticCode), true, &c);
    // SAFETY: all populated bodies match their new wire positions.
    let next = unsafe {
        program.patch_base().prepare_aot(
            program.patch_predecessor().unwrap(),
            input,
            code,
            UpdateMode::Reloadable,
            Default::default(),
            &c,
        )
    }
    .unwrap();
    program.publish(next).unwrap();
    assert!(lease.upgrade().is_some());
    assert_eq!(actor.call(other, ()).unwrap(), 4);
    assert_eq!(actor.run_entry().unwrap().scalar::<i32>(), Some(66));
    assert_eq!(actor.aot_entries(), 4);
    assert!(lease.upgrade().is_none());
}
