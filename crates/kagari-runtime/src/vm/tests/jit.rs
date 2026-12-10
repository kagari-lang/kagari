use std::{
    cell::Cell,
    sync::{Arc, Mutex, Weak},
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::project,
    program::{CompactProgram, SlotType},
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    abi::{native::NativeCodeOwner, native_call::JIT_STATUS_OK, representation::ValueType},
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry,
        named::{NamedContract, NamedDeclaration},
    },
    ids::FunctionRef,
    jit::{JitEntry, JitImage, JitVmCtx, ScalarBody, ScalarInstruction},
    native_import::{NativeImport, binding_id},
    updates::{BodyClassification, SourceRecord},
};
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
        Bindings, LinkError, StagedProgram,
        tests::{add_body, emit, empty_product, verify, wire_draft},
    },
    compact::jit::{JitPreparation, JitPreparationConfig, JitPreparationError},
    native::binding::{NativeBindings, NativeFault, NativeFn, NativeRef, Script},
    vm::{Argument, Fault, Limits, Value, Vm, driver::DriveStatus, native::NativeCtx},
};

use super::{assert_idle, parameter};

const POLL_PC: usize = 0;
const RETURN_PC: usize = 1;
const SHIM_STACK_BYTES: usize = 16 * 1024;
const INJECTED_COMPILE_ERROR: &str = "injected JIT compile failure";

thread_local! {
    static ABI_CALLS: Cell<u32> = const { Cell::new(0) };
    static CANCEL_AT_RETURN: Cell<Option<CancellationToken>> = const { Cell::new(None) };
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
// it implements. Its sole test effect is to cancel the active token at a poll.
unsafe impl JitPreparation for ScalarShim {
    fn prepare(
        &self,
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let body = project(product, self.target, cancel)
            .map_err(|error| JitPreparationError::Compile(error.to_string()))?;
        let expected = ScalarBody {
            slots: vec![ValueType::I32],
            param_count: 1,
            instructions: vec![ScalarInstruction::Poll { pc: POLL_PC }],
            return_pc: RETURN_PC,
            result: Some(0),
        };
        if body.as_ref() != Some(&expected) {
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
        let mut entries: Vec<_> = (0..product.program().functions.len())
            .map(|_| None)
            .collect();
        // SAFETY: The projection check proves the exact one-argument identity
        // body and its two poll PCs. This shim uses no dynamic stack storage;
        // the declared stack bound also covers the test-only token cancellation.
        entries[self.target.index()] =
            Some(unsafe { JitEntry::new(scalar_identity, self.stack_bytes) });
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
    // SAFETY: Runtime admission provides a live context with its poll helper.
    let ctx = unsafe { &*ctx };
    // SAFETY: The helper receives its own invocation context and the verified PC.
    let status = unsafe { (ctx.poll)(ctx.runtime, POLL_PC) };
    if status != JIT_STATUS_OK {
        return status;
    }
    if let Some(cancel) = CANCEL_AT_RETURN.with(Cell::take) {
        // This test owns the standalone token and installs no wake subscribers.
        cancel.cancel();
    }
    // SAFETY: Use the same invocation context and the verified ReturnScalar PC.
    let status = unsafe { (ctx.poll)(ctx.runtime, RETURN_PC) };
    if status == JIT_STATUS_OK {
        // SAFETY: The exact projection has one readable scalar parameter and
        // admission supplies a separate writable result slot.
        unsafe { out.write(args.read()) };
    }
    status
}

fn scalar_fixture() -> (CompactProgram, FunctionRef) {
    let mut draft = empty_product("runtime-jit");
    let int = Ty::builtin(BuiltinType::I32);
    let index = add_body(&mut draft, "identity", int.clone());
    parameter(&mut draft, index, "value", &int);
    let body = &mut draft.functions[index];
    // The first poll distinguishes an entry fault from a ReturnScalar fault.
    emit(body, Opcode::Poll, Operands::None);
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    (draft, FunctionRef::new(index))
}

fn link(
    draft: CompactProgram,
    bindings: Bindings,
    target: FunctionRef,
    stack_bytes: usize,
    cancel: &CancellationToken,
) -> StagedProgram {
    let jit = JitPreparationConfig {
        backend: Some(Arc::new(ScalarShim::new(target, stack_bytes))),
        require_entry: false,
    };
    StagedProgram::link_initial(verify(draft).into(), bindings, &jit, cancel).unwrap()
}

fn update_fixture(value: i32) -> (CompactProgram, FunctionRef) {
    let (mut draft, target) = scalar_fixture();
    let int = Ty::builtin(BuiltinType::I32);
    let entry = add_body(&mut draft, "main", int.clone());
    let body = &mut draft.functions[entry];
    draft.exports.entry = Some(body.identity.declaration.clone());
    body.scalars.push(SlotType::Value(int));
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: value });
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    (wire_draft(draft), target)
}

#[test]
fn jit_update_preparation_and_publication_discard_failed_candidates() {
    let cancel = CancellationToken::default();
    for (verified_builder, route) in [(false, "prepare_update"), (true, "prepare_update_with")] {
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
                .runtime(Limits::default())
                .run_entry(&cancel)
                .unwrap()
                .scalar::<i32>()
        };
        let prepare = |value, cancel: &CancellationToken| {
            let (draft, _) = update_fixture(value);
            if verified_builder {
                program.prepare_update_with(cancel, |_, _| {
                    VerifiedCompactProgram::new(draft, cancel)
                        .map_err(LinkError::CandidateVerification)
                })
            } else {
                program.prepare_update(draft, cancel)
            }
        };
        let base_owner = backend.last_owner();
        assert_eq!(current(), Some(10), "{route}: initial entry");
        assert!(base_owner.upgrade().is_some(), "{route}: initial owner");

        backend.inject(PrepareInjection::CompileFailure);
        assert!(
            matches!(
                prepare(20, &cancel),
                Err(LinkError::Jit(JitPreparationError::Compile(message))) if message == INJECTED_COMPILE_ERROR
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
            matches!(prepare(30, &cancelled), Err(LinkError::Cancelled)),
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
    let body = staged.image.body_index(entry).unwrap();
    assert!(staged.image.code.jit_entry(body).is_some());
    let abi_before = ABI_CALLS.with(Cell::get);
    let mut no_frames = Vm::dedicated(
        staged.image.clone(),
        Limits {
            frames: 0,
            ..Limits::default()
        },
    );
    let Err(error) = no_frames.run(entry, &[Argument::Scalar(37)], &cancel) else {
        panic!("JIT must share logical frame admission");
    };
    assert!(matches!(error.fault, Fault::StackOverflow));
    assert_eq!(no_frames.jit_entries, 0);
    assert_vm_idle(&no_frames, 0);

    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let scoped_base = vm.heap.scoped_base();
    let Err(error) = vm.run(entry, &[Argument::Scalar(37)], &cancel) else {
        panic!("stack rejection must not return a scalar or fall back to interpreting");
    };
    assert!(matches!(error.fault, Fault::NativeStackOverflow));
    let location = error.location.unwrap();
    assert_eq!((location.body, location.pc), (body, POLL_PC));
    assert_eq!(vm.jit_entries, 0);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before);
    assert_vm_idle(&vm, scoped_base);
}

#[test]
fn cancellation_at_jit_return_scalar_reports_its_word_pc_and_leaves_no_result() {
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
    let body = staged.image.body_index(entry).unwrap();
    let image_id = staged.image.image_id();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let scoped_base = vm.heap.scoped_base();
    let abi_before = ABI_CALLS.with(Cell::get);

    CANCEL_AT_RETURN.with(|slot| slot.set(Some(cancel.clone())));
    let result = vm.run(entry, &[Argument::Scalar(37)], &cancel);
    assert!(CANCEL_AT_RETURN.with(Cell::take).is_none());
    let Err(error) = result else {
        panic!("cancelled JIT return must not publish a scalar");
    };
    assert!(matches!(error.fault, Fault::Cancelled));
    let location = error.location.unwrap();
    assert_eq!(location.image_id, image_id);
    assert_eq!(location.function.as_ref(), &identity);
    assert_eq!((location.body, location.pc), (body, RETURN_PC));
    assert_eq!(vm.jit_entries, 1);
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

fn make_callback_closure(draft: &mut CompactProgram, target: FunctionRef, main: usize) {
    let owner = draft.functions[main].identity.clone();
    let closure = &mut draft.functions[target.index()].identity;
    let original = closure.declaration.clone();
    closure.declaration = original.parent().unwrap().clone();
    closure.generated = Some(
        GeneratedEntry::Closure {
            owner: Arc::new(owner.clone()),
            site: 1,
            kind: ClosureKind::Sync,
        }
        .into(),
    );
    draft.modules[0]
        .contract
        .named_declarations
        .retain(|record| record.declaration != original);
    let evidence = &mut draft.update_evidence;
    let record = &mut evidence.bodies[target.index()];
    record.classification = BodyClassification::Closure(owner.clone());
    record.requirement.origin = closure.clone();
    evidence
        .sources
        .retain(|source| source.declaration != original);
    evidence
        .sources
        .iter_mut()
        .find(|source| source.declaration == owner.declaration)
        .unwrap()
        .bodies
        .push(closure.clone());
}

fn add_reentry_fixture(draft: &mut CompactProgram, target: FunctionRef) -> Bindings {
    let int = Ty::builtin(BuiltinType::I32);
    let callback = Ty::new(TyKind::Function {
        params: vec![int.clone()],
        result: Box::new(int.clone()),
    });
    let main = add_body(draft, "main", int.clone());
    make_callback_closure(draft, target, main);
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
    module.contract.named_declarations.push(NamedDeclaration {
        declaration: binding.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(function),
    });
    module
        .contract
        .native_declarations
        .push(declaration.clone());
    module.native_imports.push(NativeImport {
        instance: ConcreteFunctionIdentity {
            declaration: binding.clone(),
            arguments: vec![],
            generated: None,
        },
        binding: binding.clone(),
        signature: Signature {
            params: vec![callback.clone()],
            result: int.clone(),
        },
        receiver_access: None,
        result_adapter: None,
        requirements: vec![],
        callables: vec![],
    });
    draft.update_evidence.sources.push(SourceRecord {
        declaration: binding,
        tokens: vec![],
        inputs: vec![],
        calls: vec![],
        bodies: vec![],
    });

    let body = &mut draft.functions[main];
    draft.exports.entry = Some(body.identity.declaration.clone());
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
    native.bind::<CallIdentity>(declaration).unwrap();
    Bindings {
        native: Some(Arc::new(native)),
        ..Bindings::default()
    }
}

#[test]
fn native_provider_reentry_inherits_sync_but_not_scheduler_jit_capability() {
    let cancel = CancellationToken::default();
    let (mut draft, target) = scalar_fixture();
    let bindings = add_reentry_fixture(&mut draft, target);
    let staged = link(draft, bindings, target, SHIM_STACK_BYTES, &cancel);
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let scoped_base = vm.heap.scoped_base();
    let abi_before = ABI_CALLS.with(Cell::get);

    // main itself has no JIT entry; its only result is the provider's callback.
    assert!(matches!(
        vm.run_entry(&cancel).unwrap(),
        (_, Value::Scalar(37))
    ));
    assert_eq!(vm.jit_entries, 1);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 1);
    assert_vm_idle(&vm, scoped_base);

    let (task, _) = vm.start_entry(&cancel).unwrap();
    assert!(task.outcome().is_none());
    assert_eq!(vm.drive_bounded(16).unwrap(), DriveStatus::Idle);
    assert!(matches!(
        task.outcome().unwrap().as_ref(),
        Ok(Value::Scalar(37))
    ));
    assert_eq!(vm.jit_entries, 1);
    assert_eq!(ABI_CALLS.with(Cell::get), abi_before + 1);
    assert_vm_idle(&vm, scoped_base);
}
