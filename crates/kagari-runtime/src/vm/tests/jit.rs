use crate::{
    code::{patch::Binary, tests::patch},
    compact::patch::Error,
};
mod aot;
mod calls;
mod groups;

use std::{
    cell::Cell,
    sync::{Arc, Mutex, Weak},
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{
        CompactProgram, Origin,
        contract::{BodyRole, Native},
    },
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_program,
    },
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    abi::{
        native::NativeCodeOwner,
        native_call::{EXECUTION_CANCELLATION, JIT_STATUS_INVALID_RUNTIME, JIT_STATUS_OK},
        representation::{SlotType, ValueType},
    },
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    jit::{
        Home::Scalar,
        JitBlock, JitBody, JitEntry, JitImage, JitInstruction, JitSlot, JitTrap, JitTrapOrigin,
        JitVmCtx, NativeSsa, PollSite, ScalarTerminator,
        working::{InlineScope, WorkingSet},
    },
    native_import::binding_id,
};
use kagari_mir::passes::OptLevel;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    api::engine::Engine,
    code::{
        Bindings, LinkError, Published,
        tests::{add_body, emit, empty_product, verify, wire_draft},
    },
    compact::jit::{BackendCounts, JitPreparation, JitPreparationConfig, JitPreparationError},
    native::binding::{NativeBindings, NativeFault, NativeFn, NativeRef, Script, typed},
    vm::{
        Argument, Fault, Returned, RuntimeLimits, Value, Vm,
        call::Reply,
        debug::DebugTarget,
        driver::{
            DriveStatus,
            join::{ColdJoin, JoinValue},
        },
        native::NativeCtx,
    },
};

use super::{assert_idle, async_execution, core_native, function, parameter};

const ENTRY_PC: usize = 0;
const RETURN_PC: usize = 0;
const SHIM_STACK_BYTES: usize = 16 * 1024;
const INJECTED_COMPILE_ERROR: &str = "injected JIT compile failure";

thread_local! {
    static ABI_CALLS: Cell<u32> = const { Cell::new(0) };
    static CANCEL_AT_RETURN: Cell<Option<CancellationToken>> = const { Cell::new(None) };
    static LOOP_FAULT: Cell<Option<LoopFault>> = const { Cell::new(None) };
}

#[derive(Debug)]
struct StaticCode;

impl NativeCodeOwner for StaticCode {}

enum PrepareInjection {
    CompileFailure,
    CancelAfterImage,
}

#[derive(Default)]
struct PreparationProbe {
    next: Option<PrepareInjection>,
    last_owner: Weak<StaticCode>,
}

struct ScalarShim {
    target: FunctionRef,
    stack_bytes: usize,
    preparation: Mutex<PreparationProbe>,
}

impl ScalarShim {
    fn new(target: FunctionRef, stack_bytes: usize) -> Self {
        Self {
            target,
            stack_bytes,
            preparation: Mutex::default(),
        }
    }

    fn inject(&self, injection: PrepareInjection) {
        self.preparation.lock().unwrap().next = Some(injection);
    }

    fn last_owner(&self) -> Weak<StaticCode> {
        self.preparation.lock().unwrap().last_owner.clone()
    }
}

// SAFETY: Only install the statically linked shim for the one projected shape
// it implements. Its sole test effect is to cancel the active token at return.
unsafe impl JitPreparation for ScalarShim {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _target_end: usize,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let body = bodies[self.target.index()].as_ref();
        let expected = JitBody {
            // This identity shim is valid on initial link and replacement.
            scalar_receiver: body.is_some_and(|b| b.scalar_receiver),
            group_result: None,
            export_leaf: body.and_then(|b| b.export_leaf),
            ssa: NativeSsa {
                // The shim uses no native fault address. A patch can
                // move it without changing the local identity projection.
                origin: body.and_then(|b| b.ssa.origin),
                homes: Box::new([Scalar(0)]),
                ..NativeSsa::default()
            },
            overflow: Default::default(),
            slots: vec![ValueType::I32],
            param_count: 1,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator: ScalarTerminator::Return {
                    pc: RETURN_PC,
                    value: JitSlot::Scalar(0),
                },
            }],
        };
        if body != Some(&expected) {
            return Err(JitPreparationError::Compile(
                "unexpected scalar fixture".into(),
            ));
        }
        let (injection, owner) = {
            let mut probe = self.preparation.lock().unwrap();
            let injection = probe.next.take();
            if matches!(injection, Some(PrepareInjection::CompileFailure)) {
                return Err(JitPreparationError::Compile(INJECTED_COMPILE_ERROR.into()));
            }
            let owner = Arc::new(StaticCode);
            probe.last_owner = Arc::downgrade(&owner);
            (injection, owner)
        };
        let mut entries: Vec<_> = (0..bodies.len()).map(|_| None).collect();
        // SAFETY: The projection check proves the exact one-argument identity
        // body and its return PC. This shim uses no dynamic stack storage;
        // the declared stack bound also covers the test-only token cancellation.
        entries[self.target.index()] =
            Some(unsafe { JitEntry::new(scalar_identity, self.stack_bytes, 0) });
        // SAFETY: The table uses verified function order and the Rust shim is
        // linked into the test binary for the lifetime of the image.
        let image = unsafe { JitImage::new(entries, owner) };
        if matches!(injection, Some(PrepareInjection::CancelAfterImage)) {
            // Return a completed image so Runtime, not the backend, rejects it.
            cancel.cancel();
        }
        Ok(image)
    }
}

unsafe extern "C" fn scalar_identity(ctx: *mut JitVmCtx, args: *const u64, out: *mut u64) -> i32 {
    ABI_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
    // SAFETY: Runtime admission provides an exclusive live context.
    let ctx = unsafe { &mut *ctx };
    if let Some(cancel) = CANCEL_AT_RETURN.with(Cell::take) {
        // This test owns the standalone token and installs no wake subscribers.
        cancel.cancel();
    }
    // SAFETY: The exact projection has one readable scalar parameter and
    // admission supplies a separate writable result slot.
    unsafe { out.write(args.read()) };
    ctx.return_pc = RETURN_PC;
    JIT_STATUS_OK
}

fn scalar_fixture() -> (CompactProgram, FunctionRef) {
    let mut draft = empty_product("runtime-jit");
    let int = Ty::builtin(BuiltinType::I32);
    let index = add_body(&mut draft, "identity", int.clone());
    parameter(&mut draft, index, &int);
    let body = &mut draft.functions[index];
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    (draft, FunctionRef::new(index))
}

fn link(
    draft: CompactProgram,
    bindings: Bindings,
    target: FunctionRef,
    stack_bytes: usize,
    cancel: &CancellationToken,
) -> Published {
    let jit = JitPreparationConfig::eager(Arc::new(ScalarShim::new(target, stack_bytes)), false);
    Published::link_initial(verify(draft), bindings, &jit, cancel).unwrap()
}

fn update_fixture(value: i32) -> (CompactProgram, FunctionRef) {
    let (mut draft, target) = scalar_fixture();
    let int = Ty::builtin(BuiltinType::I32);
    let entry = add_body(&mut draft, "main", int.clone());
    let body = &mut draft.functions[entry];
    draft.entry = Some(FunctionRef::new(entry));
    body.scalars.push(SlotType::Value(int));
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: value });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    (wire_draft(draft), target)
}

#[test]
fn jit_update_preparation_and_publication_discard_failed_candidates() {
    let cancel = CancellationToken::default();
    for (memory, route) in [(false, "binary"), (true, "in memory")] {
        let (base, target) = update_fixture(10);
        let backend = Arc::new(ScalarShim::new(target, SHIM_STACK_BYTES));
        let program = Engine::default()
            .with_jit(backend.clone())
            .link(VerifiedCompactProgram::new(base, &cancel).unwrap(), &cancel)
            .unwrap()
            .into_shared();
        let current = || {
            // A fresh actor observes publication without retaining the retired image.
            program
                .runtime(RuntimeLimits::default())
                .run_entry(&cancel)
                .unwrap()
                .scalar::<i32>()
        };
        let prepare = |value, cancel: &CancellationToken| {
            let (draft, _) = update_fixture(value);
            let base = program.patch_base();
            let change = patch::bodies(&base.0, draft);
            let owners = change
                .modules
                .iter()
                .map(|part| part.module.identity.clone())
                .collect();
            if memory {
                let snapshot = base.0.clone();
                base.prepare(
                    change,
                    &Binary {
                        base: &snapshot,
                        owners: &owners,
                    },
                    cancel,
                )
            } else {
                let bytes = change
                    .encode(base.directory().unwrap().predecessor(), cancel)
                    .unwrap();
                base.prepare_bytes(&bytes, &owners, cancel)
            }
        };
        let base_owner = backend.last_owner();
        assert_eq!(current(), Some(10), "{route}: initial entry");
        assert!(base_owner.upgrade().is_some(), "{route}: initial owner");

        backend.inject(PrepareInjection::CompileFailure);
        assert!(
            matches!(
                prepare(20, &cancel),
                Err(Error::Link(LinkError::Jit(JitPreparationError::Compile(message)))) if message == INJECTED_COMPILE_ERROR
            ),
            "{route}: propagate the backend compile error"
        );
        assert_eq!(
            current(),
            Some(10),
            "{route}: compile failure must not publish"
        );
        assert!(
            base_owner.upgrade().is_some(),
            "{route}: compile failure lost the base owner"
        );

        let cancelled = CancellationToken::default();
        backend.inject(PrepareInjection::CancelAfterImage);
        assert!(
            matches!(
                prepare(30, &cancelled),
                Err(Error::Link(LinkError::Cancelled))
            ),
            "{route}: reject the cancelled image"
        );
        assert!(
            cancelled.check().is_err(),
            "{route}: backend did not inject cancellation"
        );
        let cancelled_owner = backend.last_owner();
        assert!(!cancelled_owner.ptr_eq(&base_owner));
        assert!(
            cancelled_owner.upgrade().is_none(),
            "{route}: cancelled image retained its owner"
        );
        assert_eq!(
            current(),
            Some(10),
            "{route}: cancellation must not publish"
        );
        assert!(
            base_owner.upgrade().is_some(),
            "{route}: cancellation lost the base owner"
        );

        let stale = prepare(40, &cancel).unwrap();
        let stale_owner = backend.last_owner();
        let winner = prepare(50, &cancel).unwrap();
        let winner_owner = backend.last_owner();
        assert!(
            stale_owner.upgrade().is_some(),
            "{route}: staged image must own its code"
        );
        assert!(
            winner_owner.upgrade().is_some(),
            "{route}: winner must own its code"
        );
        assert_eq!(current(), Some(10), "{route}: staging must not publish");
        program.publish(winner).unwrap();
        assert_eq!(current(), Some(50), "{route}: winner must become active");
        assert!(
            matches!(program.publish(stale), Err(error) if matches!(error.fault, Fault::StaleImage)),
            "{route}: reject stale image"
        );
        assert!(
            stale_owner.upgrade().is_none(),
            "{route}: stale image retained its owner"
        );
        assert_eq!(
            current(),
            Some(50),
            "{route}: stale publish must preserve the winner"
        );
        assert!(
            winner_owner.upgrade().is_some(),
            "{route}: stale publish lost the winner owner"
        );
    }
}

fn jit_exclusion_fixture(value: i32) -> (CompactProgram, FunctionRef) {
    let (mut draft, target) = scalar_fixture();
    let int = Ty::builtin(BuiltinType::I32);
    let entry = add_body(&mut draft, "main", int.clone());
    let body = &mut draft.functions[entry];
    draft.entry = Some(FunctionRef::new(entry));
    body.scalars.push(SlotType::Value(int));
    body.max_out_scalars = 1;
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: value });
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 });
    emit(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 1,
            result: ResultSlot::Scalar(0),
            target: target.index() as u32,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    (wire_draft(draft), target)
}

#[test]
fn jit_entry_exclusions_are_actor_local_and_exact_across_publication() {
    let cancel = CancellationToken::default();
    let (base, target) = jit_exclusion_fixture(37);
    let target_identity = base.functions[target.index()].identity.clone();
    let backend = Arc::new(ScalarShim::new(target, SHIM_STACK_BYTES));
    let program = Engine::default()
        .with_jit(backend.clone())
        .link(VerifiedCompactProgram::new(base, &cancel).unwrap(), &cancel)
        .unwrap()
        .into_shared();
    let old_owner = backend.last_owner();
    let mut actor_a = program.runtime(RuntimeLimits::default());
    let mut actor_b = program.runtime(RuntimeLimits::default());
    let observed = actor_a.start_entry(&cancel).unwrap();
    let mut leaf_return = None;
    assert_eq!(
        actor_a
            .drive_observed(&mut |point| {
                assert!(point.is_for(observed.debug_target()));
                if point.opcode() == Opcode::ReturnScalar
                    && point
                        .site(0)
                        .is_some_and(|site| site.function == &target_identity)
                {
                    assert!(leaf_return.replace(point.location(0).unwrap()).is_none());
                }
            })
            .unwrap(),
        DriveStatus::Idle
    );
    assert_eq!(
        observed
            .outcome()
            .unwrap()
            .result()
            .unwrap()
            .scalar::<i32>(),
        Some(37)
    );
    assert_eq!(
        actor_a.jit_entries(),
        0,
        "observed drive interprets the leaf"
    );
    drop(observed);
    let old = leaf_return
        .as_ref()
        .expect("observed the target leaf return");
    assert_eq!(old.pc, RETURN_PC);
    assert_eq!(
        actor_a.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(37)
    );
    assert_eq!(actor_a.jit_entries(), 1);

    actor_a.set_jit_exclusions(&[old]).unwrap();
    actor_a.start_backend_observation();
    assert_eq!(
        actor_a.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(37)
    );
    assert_eq!(actor_a.jit_entries(), 1, "actor A interprets the leaf");
    assert_eq!(
        actor_a.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 2,
            jit: 0,
            aot: 0
        })
    );
    actor_b.start_backend_observation();
    assert_eq!(
        actor_b.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(37)
    );
    assert_eq!(
        actor_b.jit_entries(),
        1,
        "actor B still enters the same leaf"
    );
    assert_eq!(
        actor_b.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 1,
            jit: 1,
            aot: 0
        })
    );

    actor_a.set_jit_exclusions(&[]).unwrap();
    assert_eq!(
        actor_a.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(37)
    );
    assert_eq!(actor_a.jit_entries(), 2, "clearing restores JIT entry");
    actor_a.set_jit_exclusions(&[old]).unwrap();

    let replace = |value| {
        let (replacement, _) = jit_exclusion_fixture(value);
        let base = program.patch_base();
        let slot = base.0.function_ref(&target_identity).unwrap();
        let unit = Arc::downgrade(&base.0.revision.code.ordinary(slot).unwrap().unit);
        let change = patch::bodies(&base.0, replacement);
        let owners = change
            .modules
            .iter()
            .map(|part| part.module.identity.clone())
            .collect();
        let bytes = change
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        let update = base.prepare_bytes(&bytes, &owners, &cancel).unwrap();
        program.publish(update).unwrap();
        unit
    };
    let old_unit = replace(73);
    assert_eq!(
        actor_a.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(73)
    );
    assert_eq!(
        actor_a.jit_entries(),
        3,
        "v2 has the same body index but a different image"
    );
    assert!(old_unit.upgrade().is_some());
    drop(actor_b);
    assert!(
        old_unit.upgrade().is_none(),
        "the exclusion must not pin the v1 definition"
    );
    // Only the cache can still own the general entry. Keep the exclusion
    // installed across cleanup and check the actual allocation separately.
    assert!(old_owner.upgrade().is_some());
    replace(89);
    assert_eq!(
        actor_a.run_entry(&cancel).unwrap().scalar::<i32>(),
        Some(89)
    );
    assert_eq!(actor_a.jit_entries(), 4);
    assert!(
        old_owner.upgrade().is_none(),
        "the exclusion must not pin v1 code"
    );

    let current = backend.last_owner();
    let base = program.patch_base();
    let jit = base.0.revision.compiled.backend().unwrap();
    jit.clear_optional_entries();
    assert!(current.upgrade().is_some(), "actor A still owns its view");
    let mut fresh = program.runtime(RuntimeLimits::default());
    for actor in [&mut fresh, &mut actor_a] {
        actor.start_backend_observation();
        assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(89));
        assert_eq!(
            actor.take_backend_observation(),
            Some(BackendCounts {
                interpreted: 2,
                jit: 0,
                aot: 0
            })
        );
    }
    assert_eq!(actor_a.jit_entries(), 4);
    assert!(
        current.upgrade().is_none(),
        "verified code cannot pin JIT text"
    );
}

fn assert_vm_idle(vm: &Vm, scoped_base: usize) {
    let scratch = vm.dedicated.as_deref().unwrap();
    assert_idle(scratch);
    assert_eq!(scratch.reentry_depth, 0);
    assert_eq!(vm.heap.scoped_base(), scoped_base);
}

#[test]
fn insufficient_machine_stack_rejects_the_admitted_body_before_abi_entry() {
    let cancel = CancellationToken::default();
    let (draft, target) = scalar_fixture();
    let identity = draft.functions[target.index()].identity.clone();
    // An upper bound beyond any usable thread stack, without creating a large
    // frame or depending on the test runner's actual stack size.
    let staged = link(
        draft,
        Bindings::default(),
        target,
        isize::MAX as usize,
        &cancel,
    );
    let entry = staged.function_ref(&identity).unwrap();
    let body = staged.revision.body_index(entry).unwrap();
    let mut view = None;
    staged
        .revision
        .compiled
        .backend()
        .unwrap()
        .refresh(&mut view);
    assert!(
        view.unwrap()
            .machine(staged.revision.code.resolved(body).body.id())
            .is_some()
    );
    let abi_before = ABI_CALLS.with(Cell::get);
    let mut no_frames = Vm::dedicated(
        staged.revision.clone(),
        RuntimeLimits {
            max_stack_bytes: super::entry_bytes(&staged.revision, entry) - 1,
            ..RuntimeLimits::default()
        },
    );
    let Err(error) = no_frames.run(entry, &[Argument::Scalar(37)], &cancel) else {
        panic!("entry storage must be admitted before crossing the JIT ABI");
    };
    assert!(matches!(error.fault, Fault::StackOverflow));
    assert_eq!(no_frames.jit_entries(), 0);
    assert_vm_idle(&no_frames, 0);

    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let scoped_base = vm.heap.scoped_base();
    let Err(error) = vm.run(entry, &[Argument::Scalar(37)], &cancel) else {
        panic!("stack rejection must not return a scalar or fall back to interpreting");
    };
    assert!(matches!(error.fault, Fault::NativeStackOverflow));
    let location = error.location.unwrap();
    assert_eq!((location.body, location.pc), (body, ENTRY_PC));
    assert_eq!(vm.jit_entries(), 0);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before);
    assert_vm_idle(&vm, scoped_base);
}

#[test]
fn native_return_pc_rejects_unset_non_return_and_wide_payload_words() {
    let cancel = CancellationToken::default();
    let mut draft = empty_product("native-return-pc");
    let int = Ty::builtin(BuiltinType::I32);
    let index = add_body(&mut draft, "wide_return", int.clone());
    let body = &mut draft.functions[index];
    body.scalars = vec![SlotType::Value(int); 257];
    let load_pc = body.words.len();
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 256, imm: 37 });
    let return_pc = body.words.len();
    emit(body, Opcode::ReturnScalar, Operands::A { a: 256 });
    let end = body.words.len();
    assert_eq!((load_pc, return_pc, end), (0, 2, 4));
    let staged = Published::link(verify(draft), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    vm.with_execution([0, 257], &cancel, |execution| {
        execution.enter(FunctionRef::new(index), &[]).unwrap();
        let admitted = *execution.scratch.frames.last().unwrap();
        let lease = execution.resolved(admitted).body.clone();
        let body = lease.function();
        for pc in [usize::MAX, end, load_pc, 1, return_pc + 1] {
            assert!(matches!(
                execution.return_from_jit(body, pc, [37, 0, 0, 0]),
                Err(Fault::InvalidEntry)
            ));
            assert_eq!(*execution.scratch.frames.last().unwrap(), admitted);
        }
        assert!(matches!(
            execution
                .return_from_jit(body, return_pc, [37, 0, 0, 0])
                .unwrap(),
            Reply::Value(Returned::Scalar(37))
        ));
        assert_eq!(
            body.word_pc(execution.scratch.frames.last().unwrap().pc),
            return_pc
        );
    });
    assert_vm_idle(&vm, 0);
}

#[test]
fn native_return_pc_cannot_wrap_to_a_single_word_body() {
    let cancel = CancellationToken::default();
    let (draft, target) = scalar_fixture();
    let staged = Published::link(verify(draft), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |execution| {
        execution.enter(target, &[Argument::Scalar(37)]).unwrap();
        let admitted = *execution.scratch.frames.last().unwrap();
        let lease = execution.resolved(admitted).body.clone();
        let body = lease.function();
        // Single-word bodies omit the start bitmap. Neither an out-of-bounds
        // record nor a high word narrowing to the real return can be accepted.
        for pc in [1, usize::try_from(1_u64 << 32).unwrap_or(usize::MAX)] {
            assert!(matches!(
                execution.return_from_jit(body, pc, [37, 0, 0, 0]),
                Err(Fault::InvalidEntry)
            ));
            assert_eq!(*execution.scratch.frames.last().unwrap(), admitted);
        }
    });
    assert_vm_idle(&vm, 0);
}

#[test]
fn native_scalar_return_records_its_pc_without_checking_cancellation() {
    let cancel = CancellationToken::default();
    let (draft, target) = scalar_fixture();
    let identity = draft.functions[target.index()].identity.clone();
    let staged = link(
        draft,
        Bindings::default(),
        target,
        SHIM_STACK_BYTES,
        &cancel,
    );
    let entry = staged.function_ref(&identity).unwrap();
    let body = staged.revision.body_index(entry).unwrap();
    let image_id = staged.revision.image_id();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let scoped_base = vm.heap.scoped_base();
    let abi_before = ABI_CALLS.with(Cell::get);

    CANCEL_AT_RETURN.with(|slot| slot.set(Some(cancel.clone())));
    let result = vm.run(entry, &[Argument::Scalar(37)], &cancel);
    assert!(CANCEL_AT_RETURN.with(Cell::take).is_none());
    assert!(cancel.check().is_err());
    assert!(matches!(result.unwrap(), Value::Scalar(37)));
    assert_eq!(vm.view.revision.image_id(), image_id);
    assert_eq!(vm.view.revision.body_index(entry), Some(body));
    assert_eq!(vm.jit_entries(), 1);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 1);
    assert_vm_idle(&vm, scoped_base);

    assert!(matches!(
        vm.run(
            entry,
            &[Argument::Scalar(73)],
            &CancellationToken::default()
        )
        .unwrap(),
        Value::Scalar(73)
    ));
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 2);
    assert_vm_idle(&vm, scoped_base);
}

struct LoopFault {
    pc: usize,
    interrupt: Option<(CancellationToken, usize, u64)>,
}

struct ForLoopFaultShim {
    target: FunctionRef,
    parent: FunctionRef,
    call: usize,
    pc: usize,
}

// SAFETY: This probe is installed only for the verified counted fixture and
// invoked only for first-iteration failures, none of which write a result.
unsafe impl JitPreparation for ForLoopFaultShim {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _target_end: usize,
        _cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let body = bodies[self.target.index()].as_ref();
        if !body.is_some_and(|body| {
            body.param_count == 2
                && body.slots.starts_with(&[ValueType::I32, ValueType::I32])
                && body.blocks.iter().any(|block| {
                    matches!(block.terminator, ScalarTerminator::ForLoop { pc, step: 1, .. } if pc as usize == self.pc)
                })
        }) {
            return Err(JitPreparationError::Compile(
                "unexpected counted loop fixture".into(),
            ));
        }
        if !bodies[self.parent.index()].as_ref().is_some_and(|parent| {
            parent.param_count == 2 && parent.slots.starts_with(&[ValueType::I32, ValueType::I32])
                && parent.blocks.iter().flat_map(|b| &b.instructions).any(|op|
                    matches!(op, JitInstruction::Direct(site) if site.pc == self.call && site.target == self.target.index()))
        }) {
            return Err(JitPreparationError::Compile("missing counted caller".into()));
        }
        let mut entries: Vec<_> = (0..bodies.len()).map(|_| None).collect();
        for function in [self.target, self.parent] {
            // SAFETY: Both entries read the same verified two-argument
            // prefix. Only their physical frames differ on the taken edge.
            entries[function.index()] =
                Some(unsafe { JitEntry::new(first_loop_fault, SHIM_STACK_BYTES, 0) });
        }
        // SAFETY: The table is in verified function order and the shim is static.
        Ok(unsafe { JitImage::new(entries, Arc::new(StaticCode)) })
    }
}

unsafe extern "C" fn first_loop_fault(ctx: *mut JitVmCtx, args: *const u64, _: *mut u64) -> i32 {
    let Some(LoopFault { pc, interrupt }) = LOOP_FAULT.with(Cell::take) else {
        return JIT_STATUS_INVALID_RUNTIME;
    };
    // SAFETY: Admission supplies the live context and two readable scalar arguments.
    let (ctx, [index, limit]) = unsafe { (&mut *ctx, args.cast::<[u64; 2]>().read()) };

    // The first accumulation (0 + index) cannot overflow. The step can.
    let Some(next) = (index as i32).checked_add(1) else {
        return JitTrap::Overflow
            .status(pc)
            .unwrap_or(JIT_STATUS_INVALID_RUNTIME);
    };
    if EXECUTION_CANCELLATION
        && next < limit as i32
        && let Some((cancel, site, origin)) = interrupt
    {
        cancel.cancel();
        // SAFETY: The shim supplied the checked edge and its actual caller.
        let status = unsafe { (ctx.poll)(ctx.runtime, site) };
        if site & PollSite::UNFRAMED != 0 {
            if JitTrap::from_status(status) != Some((JitTrap::CancelledBackEdge, pc)) {
                return JIT_STATUS_INVALID_RUNTIME;
            }
            ctx.trap_origin = origin;
        }
        if status != JIT_STATUS_OK {
            return status;
        }
    }
    JIT_STATUS_INVALID_RUNTIME
}

#[test]
fn jit_fused_loop_faults_keep_the_step_and_back_edge_source_origins_distinct() {
    let cancel = CancellationToken::default();
    let product = async_execution::compile_control(&cancel);
    let (target, identity) = function(&product, "counted");
    let (parent, caller) = function(&product, "subchain");
    let call = product
        .instructions(parent)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::CallDirect)
        .unwrap()
        .start_pc;
    let pc = product
        .instructions(target)
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::ForLoopI32)
        .unwrap()
        .start_pc;
    let span = |origin: &Origin| match origin {
        Origin::Source { span, .. } => span.clone(),
        Origin::Synthetic => panic!("expected authored loop origin"),
    };
    let step_span = span(
        &product
            .function(target)
            .unwrap()
            .debug
            .origins
            .iter()
            .find(|entry| entry.pc as usize == pc)
            .unwrap()
            .origin,
    );
    let edge_span = span(product.for_loop_back_edge_origin(target, pc).unwrap());
    assert_ne!(step_span, edge_span);

    let jit = JitPreparationConfig::eager(
        Arc::new(ForLoopFaultShim {
            target,
            parent,
            call,
            pc,
        }),
        false,
    );
    let staged = Published::link_initial(
        product,
        Bindings {
            native: Some(Arc::new(core_native(&cancel))),
            ..Bindings::default()
        },
        &jit,
        &cancel,
    )
    .unwrap();
    let entry = staged.function_ref(&identity).unwrap();
    let outer = staged.function_ref(&caller).unwrap();
    let body = staged.revision.body_index(entry).unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let scoped_base = vm.heap.scoped_base();
    let edge = PollSite::ForLoopBackEdge(pc).encode().unwrap();
    let working = WorkingSet {
        scopes: vec![InlineScope {
            target: target.index(),
            call,
            inputs: None,
            operands: 0,
            definitions: 0,
            roots: 0,
            arguments: Default::default(),
        }],
        ..Default::default()
    };
    let (_, nested) = PollSite::ForLoopBackEdge(WorkingSet::base(1).unwrap() + pc)
        .in_frame(&working, &[])
        .unwrap();
    for (entry, args, site, expected_span) in [
        (entry, [1, 30], Some(edge), edge_span.clone()),
        (outer, [1, 30], Some(nested), edge_span.clone()),
        (outer, [1, 30], Some(edge | PollSite::UNFRAMED), edge_span),
        (entry, [i32::MAX as u64; 2], None, step_span),
    ] {
        let at_back_edge = site.is_some();
        if at_back_edge && !EXECUTION_CANCELLATION {
            // This shim only models failed first iterations; actual backend
            // loop tests cover successful non-cancelling back edges.
            continue;
        }
        let cancel = CancellationToken::default();
        LOOP_FAULT.with(|slot| {
            slot.set(Some(LoopFault {
                pc,
                interrupt: site.map(|raw| {
                    (
                        cancel.clone(),
                        raw,
                        JitTrapOrigin::encode(target.index(), call).unwrap(),
                    )
                }),
            }))
        });
        let result = vm.run(entry, &args.map(Argument::Scalar), &cancel);
        assert!(LOOP_FAULT.with(Cell::take).is_none(), "expected ABI entry");
        let Err(error) = result else {
            panic!("loop fault must not publish a result");
        };
        assert!(matches!(
            (at_back_edge, &error.fault),
            (true, Fault::Cancelled) | (false, Fault::Overflow)
        ));
        let location = error.location.unwrap();
        assert_eq!((location.body, location.pc), (body, pc));
        assert_eq!(location.source.unwrap().span, expected_span);
        assert_vm_idle(&vm, scoped_base);
    }
}

struct CallIdentity;

type Identity = Script<(i32,), i32>;

impl NativeFn for CallIdentity {
    type Args = (Identity,);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (callback,): (NativeRef<'call, Identity>,),
    ) -> Result<i32, NativeFault> {
        match cx.call_script(&callback, &[Argument::Scalar(37)]) {
            Ok(Value::Scalar(bits)) => Ok(bits as i32),
            Ok(_) => Err(NativeFault::Failed("expected scalar callback result")),
            Err(error) => Err(NativeFault::Execution(Arc::new(error))),
        }
    }
}

fn add_reentry_fixture(draft: &mut CompactProgram, target: FunctionRef) -> Bindings {
    let int = Ty::builtin(BuiltinType::I32);
    let callback = Ty::new(TyKind::Function {
        params: vec![int.clone()],
        result: Box::new(int.clone()),
    });
    let main = add_body(draft, "main", int.clone());
    draft.functions[target.index()].role = BodyRole::Captured;
    let module = &mut draft.modules[0];
    let binding = binding_id(&module.identity, "call_identity").unwrap();
    let function = FnDecl {
        signature: FnSignatureCore {
            name: "call_identity".into(),
            params: vec![Param {
                name: "callback".into(),
                ty: callback.clone(),
                mutable: false,
            }],
            generic_params: vec![],
            bounds: vec![],
            return_type: int.clone(),
        },
        implementation: CallableImplementation::Native(binding.clone()),
        host_policy: None,
        method_policy: Default::default(),
    };
    let declaration = NativeDeclaration {
        function: function.clone(),
        declaration: binding.clone(),
        callable_requirements: vec![],
        concrete_result: None,
    };
    module.native_imports.push(Native {
        access: Visibility::Private,
        instance: ConcreteFunctionIdentity {
            declaration: binding.clone(),
            arguments: vec![],
            generated: None,
        },
        signature: Signature {
            params: vec![callback.clone()],
            result: int.clone(),
        },
        receiver_access: None,
        result_adapter: None,
        callbacks: vec![],
    });
    let body = &mut draft.functions[main];
    draft.entry = Some(FunctionRef::new(main));
    body.refs.push(SlotType::Value(callback));
    body.scalars.push(SlotType::Value(int));
    body.max_out_refs = 1;
    emit(
        body,
        Opcode::MakeClosure,
        Operands::MakeClosure {
            dst: 0,
            ref_base: 0,
            scalar_base: 0,
            target: target.index() as u32,
        },
    );
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 1, b: 0 });
    emit(
        body,
        Opcode::CallNative,
        Operands::CallNative {
            ref_base: 1,
            scalar_base: 0,
            result: ResultSlot::Scalar(0),
            import: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    let mut native = NativeBindings::default();
    native
        .bind_operation(declaration, typed::<CallIdentity>())
        .unwrap();
    Bindings {
        native: Some(Arc::new(native)),
        ..Bindings::default()
    }
}

struct BranchIdentityShim(FunctionRef);

// SAFETY: this entry implements only the verified scalar identity projection.
// Async resume bodies and all other functions remain without native entries.
unsafe impl JitPreparation for BranchIdentityShim {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        _target_end: usize,
        _cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let projected = bodies[self.0.index()].as_ref();
        assert_eq!(
            projected,
            Some(&JitBody {
                scalar_receiver: true,
                group_result: None,
                // No projected direct or interface consumer requires a leaf export.
                export_leaf: None,
                ssa: NativeSsa {
                    origin: Some(self.0.index() as u32),
                    homes: Box::new([Scalar(0), Scalar(1)]),
                    ..NativeSsa::default()
                },
                overflow: Default::default(),
                slots: vec![ValueType::I32, ValueType::I32],
                param_count: 1,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![JitInstruction::Copy { dst: 1, src: 0 }],
                    terminator: ScalarTerminator::Return {
                        pc: 1,
                        value: JitSlot::Scalar(1)
                    },
                }],
            })
        );
        let mut entries: Vec<_> = (0..bodies.len()).map(|_| None).collect();
        // SAFETY: the exact projection above proves the argument and return
        // contract. The fixed bound covers this leaf shim.
        entries[self.0.index()] =
            Some(unsafe { JitEntry::new(branch_identity, SHIM_STACK_BYTES, 0) });
        // SAFETY: entries keep verified body order and use statically linked code.
        Ok(unsafe { JitImage::new(entries, Arc::new(StaticCode)) })
    }
}

unsafe extern "C" fn branch_identity(ctx: *mut JitVmCtx, args: *const u64, out: *mut u64) -> i32 {
    ABI_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
    // SAFETY: admission supplies a live context, one scalar argument and a
    // disjoint output. No return helper is needed.
    unsafe {
        let value = args.read();
        let ctx = &mut *ctx;
        out.write(value);
        ctx.return_pc = 1;
        JIT_STATUS_OK
    }
}

#[test]
fn observed_branches_interpret_and_resumed_branches_enter_only_new_sync_frames() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(
        "scheduler-jit.kgr",
        include_str!("../../../tests/fixtures/compact-kernel-scheduler-jit.kgr"),
    ));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), &cancel).unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    let verified = VerifiedCompactProgram::new(
        compact_emit::emit_with_level(&mir, OptLevel::None, &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let (identity, _) = function(&verified, "identity");
    let jit = JitPreparationConfig::eager(Arc::new(BranchIdentityShim(identity)), false);
    let staged = Published::link_initial(
        verified,
        Bindings {
            native: Some(Arc::new(core_native(&cancel))),
            ..Bindings::default()
        },
        &jit,
        &cancel,
    )
    .unwrap();
    let factory = staged.bind_export("branch").unwrap();
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let scoped_base = vm.heap.scoped_base();
    let branches = [17, 25].map(|seed| {
        let (pending, complete) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let Value::Ref(future) = vm
            .run_named(
                &factory,
                &[Argument::Ref(&pending), Argument::Scalar(seed)],
                &cancel,
            )
            .unwrap()
        else {
            panic!("expected a cold branch");
        };
        (future, complete)
    });
    let [(left, left_done), (right, right_done)] = branches;
    let joined = vm.start_join(ColdJoin::new([&left, &right])).unwrap();
    drop((left, right));
    let abi_before = ABI_CALLS.with(Cell::get);
    let jit_before = vm.jit_entries();
    vm.start_backend_observation();
    assert_eq!(
        vm.drive_observed(&mut |_| panic!("private branches have no DebugPoint"), None)
            .unwrap(),
        DriveStatus::Waiting
    );
    assert!(joined.outcome().is_none());
    assert_eq!(vm.jit_entries(), jit_before);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before);
    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 4,
            jit: 0,
            aot: 0
        })
    );
    assert_vm_idle(&vm, scoped_base);

    // The parked resume frames keep interpreting; only the new identity calls
    // after their Await may enter native code on this unobserved drive.
    assert!(left_done.complete(Value::Scalar(3)).unwrap());
    assert!(right_done.complete(Value::Scalar(5)).unwrap());
    vm.start_backend_observation();
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert_eq!(vm.jit_entries(), jit_before + 2);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 2);
    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 0,
            jit: 2,
            aot: 0
        })
    );
    let outcome = joined.outcome().unwrap();
    let JoinValue::Pair(values) = outcome.as_ref().as_ref().unwrap() else {
        panic!("expected both completed branches");
    };
    assert!(matches!(values, [Value::Scalar(20), Value::Scalar(30)]));
    assert_vm_idle(&vm, scoped_base);
}

#[test]
fn native_provider_reentry_inherits_unobserved_jit_capability() {
    let cancel = CancellationToken::default();
    let (mut draft, target) = scalar_fixture();
    let bindings = add_reentry_fixture(&mut draft, target);
    let staged = link(draft, bindings, target, SHIM_STACK_BYTES, &cancel);
    let mut vm = Vm::dedicated(staged.revision, RuntimeLimits::default());
    let scoped_base = vm.heap.scoped_base();
    let abi_before = ABI_CALLS.with(Cell::get);

    // main itself has no JIT entry; its only result is the provider's callback.
    vm.start_backend_observation();
    assert!(matches!(
        vm.run_entry(&cancel).unwrap(),
        (_, Value::Scalar(37))
    ));
    assert_eq!(vm.jit_entries(), 1);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 1);
    assert_vm_idle(&vm, scoped_base);

    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 1,
            jit: 1,
            aot: 0
        })
    );
    vm.start_backend_observation();
    let (task, _) = vm.start_entry(&cancel).unwrap();
    assert!(task.outcome().is_none());
    assert_eq!(vm.drive_watched(None).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        task.outcome().unwrap().as_ref(),
        Ok(Value::Scalar(37))
    ));
    assert_eq!(vm.jit_entries(), 2);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 2);
    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 1,
            jit: 1,
            aot: 0
        })
    );
    assert_vm_idle(&vm, scoped_base);

    vm.start_backend_observation();
    let (observed, _) = vm.start_entry(&cancel).unwrap();
    let mut points = 0;
    assert_eq!(
        vm.drive_observed(
            &mut |point| {
                assert!(point.is_for(DebugTarget::new(&observed)));
                points += 1;
            },
            None,
        )
        .unwrap(),
        DriveStatus::Idle
    );
    assert!(points > 0);
    assert!(matches!(
        observed.outcome().unwrap().as_ref(),
        Ok(Value::Scalar(37))
    ));
    assert_eq!(vm.jit_entries(), 2);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 2);
    assert_eq!(
        vm.take_backend_observation(),
        Some(BackendCounts {
            interpreted: 2,
            jit: 0,
            aot: 0
        })
    );
    assert_vm_idle(&vm, scoped_base);
}
