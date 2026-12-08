mod providers;

use super::{AotAdmissionError, AotSelectionError, LinkInput};
use crate::kernel::{
    code::{Bindings, StagedProgram, tests::authored},
    vm::{Fault, Limits, Value, Vm, publication::SharedProgram},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    compact::{
        artifact::CompactArtifact,
        native::{MetadataError, bundle, validate},
        program::CompactProgram,
        verify::VerifiedCompactProgram,
        word::{Opcode, Operands},
    },
    instruction::ConstantOperand,
    program::ModuleRef,
};
use kagari_exec::{
    abi::{
        native::{BackendId, BackendTarget, ExecutableEntryPoint, NativeCodeOwner},
        native_call::{
            JIT_POLL_EXECUTION_SYMBOL, JIT_STATUS_OK, JitCompiledFunction, JitValue,
            NativeInvocationContext,
        },
    },
    ids::FunctionRef,
    native::{
        ExecutableFunctionArtifact, ExecutableSafepoint, ExecutableSafepointKind,
        ExecutableStackMap, NativeCompilationProduct,
    },
};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

const V1: &str = include_str!("../../../../tests/fixtures/compact-kernel-aot-v1.kgr");
const V2: &str = include_str!("../../../../tests/fixtures/compact-kernel-aot-v2.kgr");
const RETURN_PC: usize = 2;

thread_local! {
    static ENTERED: Cell<u32> = const { Cell::new(0) };
    static CANCEL_AT_RETURN: RefCell<Option<CancellationToken>> = const { RefCell::new(None) };
}

#[derive(Debug)]
struct StaticCode;

impl NativeCodeOwner for StaticCode {}

fn load_fixture(source: &str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    seal(authored("compact-kernel-aot.kgr", source, cancel), cancel)
}

fn seal(draft: CompactProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let program = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let bytes = CompactArtifact::from_verified(program, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let (program, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    program
}

fn main_id(product: &VerifiedCompactProgram) -> FunctionRef {
    let program = product.program();
    let main = program.exports.entry.as_ref().unwrap();
    FunctionRef::new(
        program
            .functions
            .iter()
            .position(|body| body.identity.named_declaration() == Some(main))
            .unwrap(),
    )
}

fn descriptor(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    owner: Arc<StaticCode>,
) -> NativeCompilationProduct {
    let code = program.instructions(id).unwrap();
    assert_eq!(
        code.iter()
            .map(|op| (op.start_pc, op.opcode))
            .collect::<Vec<_>>(),
        [
            (0, Opcode::Poll),
            (1, Opcode::LoadConst),
            (RETURN_PC, Opcode::ReturnScalar)
        ]
    );
    let Operands::Index { reg, index } = code[1].operands else {
        panic!("expected the instruction to load a constant");
    };
    assert_eq!(code[2].operands, Operands::A { a: reg });
    let module = &program.program().modules[program.owner_module(id).unwrap().index()];
    assert_eq!(
        module.constants[index as usize].value,
        ConstantOperand::I32(42)
    );
    let mut artifact = ExecutableFunctionArtifact::new(
        BackendId::new("kernel-test-native"),
        BackendTarget::new("host", usize::BITS as u8),
        id,
    );
    let entry: JitCompiledFunction = answer_42;
    artifact.code.entry = ExecutableEntryPoint::Native {
        symbol: bundle::symbol(id),
        address: entry as *const () as usize,
    };
    artifact.safepoints = [0, RETURN_PC]
        .map(|instruction_offset| ExecutableSafepoint {
            instruction_offset,
            kind: ExecutableSafepointKind::RuntimeHelperCall {
                helper: JIT_POLL_EXECUTION_SYMBOL.into(),
            },
            stack_map: ExecutableStackMap::empty(),
        })
        .into();
    NativeCompilationProduct { artifact, owner }
}

unsafe extern "C" fn answer_42(
    context: *const NativeInvocationContext,
    result: *mut JitValue,
) -> i32 {
    // SAFETY: the invocation supplies the live scalar ABI context/table and result.
    let context = unsafe { &*context };
    let helper = unsafe { (*context.helpers).poll_execution };
    ENTERED.set(ENTERED.get() + 1);
    for pc in [0, RETURN_PC as u64] {
        if pc == RETURN_PC as u64
            && let Some(cancel) = CANCEL_AT_RETURN.take()
        {
            cancel.cancel();
        }
        let status = unsafe { helper(context.runtime, pc) };
        if status != JIT_STATUS_OK {
            return status;
        }
    }
    unsafe { result.write(JitValue::i32(42)) };
    JIT_STATUS_OK
}

#[test]
fn mount_stays_with_exact_body_and_lease_across_same_slot_publication() {
    let cancel = CancellationToken::default();
    let exact = load_fixture(V1, &cancel);
    let id = main_id(&exact);
    let identity = exact.function(id).unwrap().identity.clone();
    let owner_module = exact.owner_module(id).unwrap();
    let owner = Arc::new(StaticCode);
    let retained = Arc::downgrade(&owner);
    let native = descriptor(&exact, id, owner);

    let different = load_fixture(V2, &cancel);
    assert_eq!(main_id(&different), id);
    assert_eq!(different.owner_module(id), Some(owner_module));
    // The two products deliberately agree on the slot, types and checked PCs.
    // Never use successful descriptor validation as proof of image identity.
    validate(&different, id, &native.artifact, &cancel).unwrap();
    let unrelated = StagedProgram::link(different, &cancel).unwrap();

    // SAFETY: answer_42 is the immutably linked ABI implementation of V1 main,
    // with the exact known return/poll sites checked by the test descriptor.
    let input = unsafe { LinkInput::trusted_aot(exact, owner_module, native, &cancel) }.unwrap();
    let linked = input
        .link_native_entry(Bindings::default(), &cancel)
        .unwrap();
    let named = linked.bind_named(&identity).unwrap();
    let slot = linked.image.entry().unwrap();
    assert_eq!(unrelated.image.entry(), Some(slot));
    let body = linked.image.body_index(slot).unwrap();
    assert_eq!(unrelated.image.body_index(slot), Some(body));
    let other = linked
        .image
        .resolve_named(&linked.bind_export("other").unwrap())
        .unwrap();
    let other = linked.image.body_index(other).unwrap();
    let lease = linked.image.code.clone();
    let mount = lease.mounted_aot().unwrap();
    assert_eq!(
        mount.resolve(&lease, other).unwrap_err(),
        AotSelectionError::WrongBody
    );
    assert_eq!(
        mount.resolve(&unrelated.image.code, body).unwrap_err(),
        AotSelectionError::WrongImage
    );

    ENTERED.set(0);
    let mut limited = Vm::dedicated(
        linked.image.clone(),
        Limits {
            frames: 0,
            ..Limits::default()
        },
    );
    assert!(matches!(
        limited.run_aot(&cancel).unwrap_err().fault,
        Fault::StackOverflow
    ));
    assert_eq!(ENTERED.get(), 0);
    drop(limited);
    let original_image = Arc::downgrade(&linked.image);
    let shared = Arc::new(SharedProgram::new(linked));
    let mut actor = Vm::actor(shared.clone(), Limits::default());
    let pending = CancellationToken::default();
    pending.cancel();
    let error = actor.run_aot(&pending).unwrap_err();
    assert!(matches!(error.fault, Fault::Cancelled) && error.location.is_none());
    assert_eq!(ENTERED.get(), 0);

    let during = CancellationToken::default();
    CANCEL_AT_RETURN.set(Some(during.clone()));
    let error = actor.run_aot(&during).unwrap_err();
    assert!(matches!(error.fault, Fault::Cancelled));
    let location = error.location.unwrap();
    assert_eq!(
        (location.image_id, location.body, location.pc),
        (lease.image_id(), body, RETURN_PC)
    );
    assert_eq!(
        location.origin.as_ref(),
        lease.body(body).unwrap().origin(RETURN_PC)
    );
    assert!(
        location
            .source
            .unwrap()
            .uri
            .ends_with("compact-kernel-aot.kgr")
    );
    assert_eq!(actor.run_aot(&cancel).unwrap().1, JitValue::i32(42));
    assert_eq!(
        ENTERED.get(),
        2,
        "cancelled and successful calls both reached native code"
    );

    let update = shared
        .prepare(&cancel, |_| {
            Ok(authored("compact-kernel-aot.kgr", V2, &cancel))
        })
        .unwrap();
    shared.publish(update).unwrap();
    let current = shared.snapshot();
    let error = actor.run_aot(&cancel).unwrap_err();
    assert!(matches!(error.fault, Fault::AotUnavailable) && error.location.is_none());
    assert_eq!(
        ENTERED.get(),
        2,
        "no AOT invocation after adopting the new image"
    );
    assert!(
        original_image.upgrade().is_none(),
        "the AOT owner must not pin the old dispatch image"
    );
    assert_eq!(current.resolve_named(&named), Some(slot));
    assert_eq!(current.body_index(slot), Some(body));
    assert_eq!(
        mount.resolve(&current.code, body).unwrap_err(),
        AotSelectionError::WrongImage
    );
    assert!(
        current.code.mounted_aot().is_none(),
        "reload must not inherit native code"
    );
    assert!(matches!(
        actor.run_named(&named, &[], &cancel).unwrap(),
        Value::Scalar(73)
    ));

    assert!(
        retained.upgrade().is_some(),
        "the retained old lease still owns the code"
    );
    assert!(mount.resolve(&lease, body).is_ok());
    drop(lease);
    assert!(
        retained.upgrade().is_none(),
        "the final exact lease releases the code"
    );
}

#[test]
fn link_input_rechecks_exact_owner_entry_and_word_pcs_before_mounting() {
    let cancel = CancellationToken::default();
    let program = load_fixture(V1, &cancel);
    let id = main_id(&program);
    let owner = program.owner_module(id).unwrap();
    let mut native = descriptor(&program, id, Arc::new(StaticCode));
    let wrong_owner = ModuleRef::new(owner.index() + 1);
    let exact = load_fixture(V1, &cancel);
    // SAFETY: the code implements this verified body; the claimed module is wrong.
    let result = unsafe { LinkInput::trusted_aot(exact, wrong_owner, native.clone(), &cancel) };
    assert_eq!(
        result.unwrap_err(),
        AotAdmissionError::WrongOwner {
            expected: owner,
            actual: wrong_owner,
        }
    );

    let mut library = authored("compact-kernel-aot.kgr", V1, &cancel);
    library.exports.entry = None;
    let library = seal(library, &cancel);
    validate(&library, id, &native.artifact, &cancel).unwrap();
    // SAFETY: the library kept the exact compiled body but no longer selects it.
    let result = unsafe { LinkInput::trusted_aot(library, owner, native.clone(), &cancel) };
    assert_eq!(result.unwrap_err(), AotAdmissionError::WrongEntry);

    native.artifact.safepoints[1].instruction_offset = 1;
    // SAFETY: the entry is the real V1 ABI witness; only its metadata was forged.
    let error = unsafe { LinkInput::trusted_aot(program, owner, native, &cancel) }.unwrap_err();
    assert_eq!(
        error,
        AotAdmissionError::Metadata(MetadataError::PointPc {
            kind: "safepoint",
            expected: Some(RETURN_PC),
            actual: Some(1),
        })
    );
}
