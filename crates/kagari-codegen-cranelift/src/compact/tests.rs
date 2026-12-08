mod metadata;

use super::{CompactJitEntry, CompactScalarEmitter};
use crate::{CraneliftBackend, internal_error, tests::mir_with_options};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    compact::{
        native::{
            OverflowStatusError,
            scalar::{self, ScalarSink},
            validate,
        },
        program::{CompactProgram, Origin},
        verify::VerifiedCompactProgram,
        wire,
        word::{DecodedInstruction, Opcode, decode_at, encode},
    },
    program::ModuleRef,
};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_compiler::{
    bytecode::{compact_emit::emit_with_level, lower_program_to_bytecode},
    source::lower::instances::MirLoweringOptions,
};
use kagari_exec::{
    abi::{
        compact_native_call::{overflow_status, overflow_word_pc},
        native::ExecutableEntryPoint,
        native_call::{
            JIT_STATUS_CANCELLED, JIT_STATUS_INTEGER_OVERFLOW, JIT_STATUS_OK, JitCompiledFunction,
            JitValue, NativeHelperTable, NativeInvocationContext,
        },
    },
    ids::FunctionRef,
    native::ExecutableFunctionArtifact,
};
use kagari_mir::{
    passes::{OptLevel, PassOptions},
    program::VerifiedMirProgram,
};
use kagari_runtime::{
    Runtime, RuntimeConfig, compact_aot,
    error::{RuntimeError, RuntimeErrorKind},
    module::{VerifiedProgram, entry::ProgramEntry},
    session::ExecutionOptions,
};
use kagari_types::{arithmetic::ArithmeticError, scalar::error::ScalarError};
use rstest::rstest;
use std::{cell::RefCell, ffi::c_void, mem, ptr};

const ADD: &str = include_str!("../../tests/fixtures/scalar-add.kgr");
const BOOL: &str = include_str!("../../tests/fixtures/scalar-bool.kgr");
const NARROW: &str = include_str!("../../tests/fixtures/scalar-narrow.kgr");
const OVERFLOW: &str = include_str!("../../tests/fixtures/scalar-overflow.kgr");
const LATER_OVERFLOW: &str = include_str!("../../tests/fixtures/scalar-overflow-later.kgr");
const IMMEDIATES: &str = include_str!("../../tests/fixtures/scalar-immediates.kgr");
const SUB_OVERFLOW: &str = include_str!("../../tests/fixtures/scalar-sub-overflow.kgr");
const MUL_OVERFLOW: &str = include_str!("../../tests/fixtures/scalar-mul-overflow.kgr");
const UNWRITTEN: JitValue = JitValue {
    tag: u8::MAX,
    _padding: [0; 7],
    payload: 91,
};

fn unoptimized_mir_options() -> MirLoweringOptions {
    MirLoweringOptions {
        optimization: PassOptions {
            level: OptLevel::None,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn emit_source(source: &str) -> CompactProgram {
    let options = unoptimized_mir_options();
    let mir = mir_with_options(source, &options);
    emit_with_level(&mir, OptLevel::None, &options.cancel).unwrap()
}

fn emit_pair(mir: &VerifiedMirProgram) -> [(VerifiedCompactProgram, FunctionRef); 2] {
    // Vary compact emission only, not the already-verified MIR input.
    let cancel = CancellationToken::default();
    [OptLevel::None, OptLevel::Release]
        .map(|level| round_trip(emit_with_level(mir, level, &cancel).unwrap()))
}

fn run_vm_i32(
    mir: &VerifiedMirProgram,
    cancellation: CancellationToken,
) -> Result<i32, RuntimeError> {
    // The Compact VM is private to its crate before cutover. Execute the same
    // checked MIR through the ordinary bytecode VM for the language-level oracle.
    let bytecode = lower_program_to_bytecode(mir, &CancellationToken::default()).unwrap();
    let mut runtime = Runtime::new(RuntimeConfig::default());
    let program = runtime
        .load_verified_program("compact-parity", VerifiedProgram::from_bytecode(bytecode))
        .unwrap();
    let module = runtime.select_program(&program).unwrap();
    let options = ExecutionOptions {
        cancellation,
        ..Default::default()
    };
    runtime
        .execute_module(&module, ProgramEntry::Main, options)
        .map(|report| report.return_value.as_i32().unwrap())
}

fn round_trip(program: CompactProgram) -> (VerifiedCompactProgram, FunctionRef) {
    let cancel = CancellationToken::default();
    let bytes = wire::encode(&program, &cancel).unwrap();
    drop(program);
    let decoded = wire::decode(&bytes, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(decoded, &cancel).unwrap();
    let id = main_id(verified.program());
    (verified, id)
}

fn main_id(program: &CompactProgram) -> FunctionRef {
    let root = &program.modules[program.root.index()].identity;
    let index = program
        .functions
        .iter()
        .position(|function| {
            function.identity.module() == root
                && function.identity.declaration.name() == Some("main")
        })
        .unwrap();
    FunctionRef::new(index)
}

#[derive(PartialEq, Eq)]
enum Cancel {
    Never,
    At(u64),
    After(u64),
    AlreadyPending,
}

struct Polls {
    pcs: RefCell<Vec<u64>>,
    cancel: CancellationToken,
    when: Cancel,
}

unsafe extern "C" fn poll(context: *const c_void, pc: u64) -> i32 {
    // SAFETY: the harness supplies a live shared Polls and code does not retain it.
    let polls = unsafe { &*context.cast::<Polls>() };
    polls.pcs.borrow_mut().push(pc);
    if polls.when == Cancel::At(pc) {
        polls.cancel.cancel();
    }
    let status = if polls.cancel.check().is_err() {
        JIT_STATUS_CANCELLED
    } else {
        JIT_STATUS_OK
    };
    if polls.when == Cancel::After(pc) {
        polls.cancel.cancel();
    }
    status
}

fn project(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    sink: &mut CompactScalarEmitter<'_, '_>,
) -> Result<(usize, Option<u32>), BackendCompileError> {
    scalar::project(
        program,
        id,
        &CancellationToken::default(),
        sink,
        &ScalarSink {
            slot: CompactScalarEmitter::slot,
            poll: CompactScalarEmitter::poll,
            constant: CompactScalarEmitter::constant,
            copy: CompactScalarEmitter::copy,
            binary: CompactScalarEmitter::binary_i32,
            reject: |error| BackendCompileError::unsupported(error.to_string()),
        },
    )
}

type JitEntry = CompactJitEntry<VerifiedCompactProgram, ModuleRef>;

fn admit(
    program: &VerifiedCompactProgram,
    artifact: &ExecutableFunctionArtifact,
) -> Result<ModuleRef, BackendCompileError> {
    let id = artifact.function;
    validate(program, id, artifact, &CancellationToken::default())
        .map_err(|error| internal_error(error.to_string()))?;
    let identity = &program.function(id).expect("validated function").identity;
    if !identity.arguments.is_empty()
        || identity.generated.is_some()
        || identity.named_declaration().is_none()
    {
        return Err(BackendCompileError::unsupported("not a closed named body"));
    }
    Ok(program.owner_module(id).expect("verified function owner"))
}

fn compile(
    backend: &CraneliftBackend,
    program: VerifiedCompactProgram,
    id: FunctionRef,
) -> Result<JitEntry, BackendCompileError> {
    // SAFETY: both callbacks use the independent verifier's facts for this exact body.
    unsafe { backend.compile_compact_entry(program, id, project, admit) }
}

fn run(
    program: VerifiedCompactProgram,
    id: FunctionRef,
    cancel: Cancel,
) -> (JitEntry, i32, JitValue, Vec<u64>) {
    let entry = {
        let backend = CraneliftBackend::for_host().unwrap();
        compile(&backend, program, id).unwrap()
    };
    let (status, result, pcs) = invoke(&entry, cancel);
    (entry, status, result, pcs)
}

fn invoke(entry: &JitEntry, when: Cancel) -> (i32, JitValue, Vec<u64>) {
    let ExecutableEntryPoint::Native { address, .. } = &entry.native().artifact.code.entry else {
        panic!("compact lift must execute finalized native code");
    };
    assert_ne!(*address, 0);
    let cancel = CancellationToken::default();
    if when == Cancel::AlreadyPending {
        cancel.cancel();
    }
    let polls = Polls {
        pcs: RefCell::new(Vec::new()),
        cancel,
        when,
    };
    let helpers = NativeHelperTable {
        poll_execution: poll,
    };
    let context = NativeInvocationContext {
        runtime: ptr::from_ref(&polls).cast(),
        helpers: &helpers,
    };
    let mut result = UNWRITTEN;
    // SAFETY: compact compile emitted this finalized host entry with exactly the
    // JitCompiledFunction C ABI. The product owns its code through the call; the
    // aligned context, callback state/table, and writable result are live and
    // disjoint. This scalar subset only uses them synchronously and retains none.
    let status = unsafe {
        let entry = mem::transmute::<usize, JitCompiledFunction>(*address);
        entry(&context, &mut result)
    };
    (status, result, polls.pcs.into_inner())
}

#[rstest]
#[case::i32(ADD, JitValue::i32(42), &[0, 3])]
#[case::bool(BOOL, JitValue::bool(true), &[0])]
fn compact_native_polls_before_publishing_scalar_result(
    #[case] source: &str,
    #[case] expected: JitValue,
    #[case] body_polls: &[u64],
) {
    let (program, id) = round_trip(emit_source(source));
    let return_pc = word_pc(program.instructions(id).unwrap(), Opcode::ReturnScalar);
    let expected_polls = [body_polls, &[return_pc]].concat();
    let (entry, status, result, pcs) = run(program, id, Cancel::At(return_pc));
    assert_eq!(status, JIT_STATUS_CANCELLED);
    assert_eq!(result, UNWRITTEN);
    assert_eq!(pcs, expected_polls);
    let safepoint = entry.native().artifact.safepoints.last().unwrap();
    assert_eq!(safepoint.instruction_offset as u64, return_pc);
    assert_source_origin(entry.program(), id, return_pc, source, source.trim_end());

    let (status, result, pcs) = invoke(&entry, Cancel::Never);
    assert_eq!(status, JIT_STATUS_OK);
    assert_eq!(result, expected);
    assert_eq!(pcs, expected_polls);
}

fn widen_first_load(program: &mut CompactProgram) {
    let id = main_id(program);
    let function = &mut program.functions[id.index()];
    let entry = decode_at(&function.words, 0).unwrap();
    assert_eq!(entry.opcode, Opcode::Poll);
    let load = decode_at(&function.words, entry.next_pc).unwrap();
    assert_eq!(load.opcode, Opcode::LoadConst);
    // Keep the same verified operation with an extension word so a mistakenly
    // reported instruction ordinal cannot agree with the actual trap word PC.
    let wide = encode(Opcode::LoadConstWide, load.operands).unwrap();
    function
        .words
        .splice(load.start_pc..load.next_pc, wide.as_words().iter().copied());
    let relocate = |pc: &mut u32| {
        if *pc as usize >= load.next_pc {
            *pc += 1;
        }
    };
    for entry in &mut function.debug.origins {
        relocate(&mut entry.pc);
    }
    for local in &mut function.debug.locals {
        relocate(&mut local.pcs.start);
        relocate(&mut local.pcs.end);
    }
}

#[test]
fn compact_native_overflow_reports_word_pc_and_source_span() {
    let options = unoptimized_mir_options();
    let mir = mir_with_options(OVERFLOW, &options);
    let mut emitted = emit_with_level(&mir, OptLevel::None, &options.cancel).unwrap();
    widen_first_load(&mut emitted);
    let (program, id) = round_trip(emitted);
    let code = program.instructions(id).unwrap();
    let add = &code[3];
    assert_eq!(add.opcode, Opcode::AddI32);
    assert_eq!(add.start_pc, 4);
    assert!(
        code[4..]
            .iter()
            .any(|instruction| instruction.opcode == Opcode::SubI32)
    );

    let (entry, status, result, pcs) = run(program, id, Cancel::After(0));
    let artifact = &entry.native().artifact;
    assert_eq!(overflow_word_pc(status), Some(4));
    assert_eq!(result, UNWRITTEN);
    assert_eq!(pcs, [0], "overflow must bypass the arithmetic poll");
    let [_, add_poll, _, _] = artifact.safepoints.as_slice() else {
        panic!("expected entry, both arithmetic safepoints, and return");
    };
    assert_eq!(add_poll.instruction_offset, 4);
    let trap = &artifact.code.traps[0];
    assert_eq!(trap.instruction_offset, 4);
    assert_source_origin(entry.program(), id, 4, OVERFLOW, "2147483647 + 1");

    let cancellation = CancellationToken::default();
    cancellation.cancel();
    let vm_fault = run_vm_i32(&mir, cancellation).unwrap_err();
    assert_eq!(vm_fault.kind(), RuntimeErrorKind::Cancelled);
    assert_eq!(
        invoke(&entry, Cancel::AlreadyPending),
        (JIT_STATUS_CANCELLED, UNWRITTEN, vec![0]),
        "the prior poll still wins when cancellation is already pending"
    );
}

#[test]
fn compact_native_returns_the_later_overflow_site_without_polling_it() {
    let mut draft = emit_source(LATER_OVERFLOW);
    widen_first_load(&mut draft);
    let (program, id) = round_trip(draft);
    let [first, later] = add_sites(&program, id);
    assert_eq!(first, 4);
    let backend = CraneliftBackend::for_host().unwrap();
    let entry = compile(&backend, program, id).unwrap();
    let cancel = CancellationToken::default();
    let metadata = validate(entry.program(), id, &entry.native().artifact, &cancel).unwrap();

    // The first add succeeds and polls. Cancellation requested immediately
    // afterward must not hide the later overflow or replace its origin.
    let (status, result, polls) = invoke(&entry, Cancel::After(first as u64));
    assert_eq!(result, UNWRITTEN);
    assert_eq!(polls, [0, first as u64]);
    let site = metadata
        .overflow_origin(status)
        .unwrap()
        .expect("checked overflow");
    assert_eq!(site.pc as usize, later);
    let Origin::Source { file: 0, span } = &site.origin else {
        panic!("later overflow must keep its own source origin");
    };
    assert_eq!(
        &LATER_OVERFLOW[span.start as usize..span.end as usize],
        "limit + 1"
    );

    assert_eq!(
        metadata.overflow_origin(JIT_STATUS_INTEGER_OVERFLOW),
        Err(OverflowStatusError::MissingWordPc)
    );
    assert_eq!(
        metadata.overflow_origin(overflow_status(2).unwrap()),
        Err(OverflowStatusError::UnknownTrap(2))
    );
    assert_eq!(
        metadata.overflow_origin(overflow_status(0).unwrap()),
        Err(OverflowStatusError::UnknownTrap(0))
    );
    assert_eq!(
        metadata.overflow_origin(JIT_STATUS_CANCELLED).unwrap(),
        None
    );

    drop(backend);
    let (program, owner, native) = entry.into_parts();
    // SAFETY: the JIT handle retains the finalized code and its checked metadata
    // with the exact seal used to compile it. The bridge consumes those parts.
    let error = unsafe { compact_aot::run_trusted(program, owner, native, &cancel) }.unwrap_err();
    assert_eq!(
        error,
        format!("integer overflow at Compact word PC {later}")
    );
}

fn add_sites(program: &VerifiedCompactProgram, id: FunctionRef) -> [usize; 2] {
    let sites: Vec<_> = program
        .instructions(id)
        .unwrap()
        .iter()
        .filter(|instruction| instruction.opcode == Opcode::AddI32)
        .map(|instruction| instruction.start_pc)
        .collect();
    sites.try_into().expect("expected two checked adds")
}

#[test]
fn compact_native_i32_immediates_preserve_values() {
    let opcodes = [
        [Opcode::AddI32, Opcode::SubI32, Opcode::MulI32],
        [Opcode::AddI32Imm, Opcode::SubI32Imm, Opcode::MulI32Imm],
    ];
    let mir = mir_with_options(IMMEDIATES, &unoptimized_mir_options());
    let vm_value = run_vm_i32(&mir, CancellationToken::default()).unwrap();
    assert_eq!(vm_value, -2032);
    for ((program, id), [add, sub, mul]) in emit_pair(&mir).into_iter().zip(opcodes) {
        let code = program.instructions(id).unwrap();
        let expected_polls =
            [Opcode::Poll, add, sub, mul, Opcode::ReturnScalar].map(|opcode| word_pc(code, opcode));
        let (entry, status, result, pcs) = run(program, id, Cancel::Never);
        assert_eq!(status, JIT_STATUS_OK);
        assert_eq!(result, JitValue::i32(vm_value));
        assert_eq!(pcs, expected_polls);

        let [entry_pc, add_pc, ..] = expected_polls;
        assert_eq!(
            invoke(&entry, Cancel::After(entry_pc)),
            (JIT_STATUS_CANCELLED, UNWRITTEN, vec![entry_pc, add_pc]),
            "successful arithmetic still reaches its own safepoint"
        );
    }
}

#[rstest]
#[case::add(OVERFLOW, "2147483647 + 1", [Opcode::AddI32, Opcode::AddI32Imm])]
#[case::sub(SUB_OVERFLOW, "-2147483648 - 1", [Opcode::SubI32, Opcode::SubI32Imm])]
#[case::mul(MUL_OVERFLOW, "1073741824 * 2", [Opcode::MulI32, Opcode::MulI32Imm])]
fn compact_native_i32_immediates_preserve_overflow_and_cancellation(
    #[case] source: &str,
    #[case] expression: &str,
    #[case] opcodes: [Opcode; 2],
) {
    let mir = mir_with_options(source, &unoptimized_mir_options());
    let vm_fault = run_vm_i32(&mir, CancellationToken::default()).unwrap_err();
    let overflow = RuntimeError::from(ScalarError::from(ArithmeticError::Overflow));
    assert_eq!(vm_fault.reason(), overflow.reason());
    let vm_span = vm_fault.trace().unwrap().frames[0].source_span.unwrap();
    assert_eq!(&source[vm_span.start..vm_span.end], expression);

    for ((program, id), opcode) in emit_pair(&mir).into_iter().zip(opcodes) {
        let code = program.instructions(id).unwrap();
        let [entry_pc, operation_pc] = [Opcode::Poll, opcode].map(|op| word_pc(code, op));
        let (entry, status, result, pcs) = run(program, id, Cancel::Never);
        assert_eq!(overflow_word_pc(status), Some(operation_pc as usize));
        assert_eq!(result, UNWRITTEN);
        assert_eq!(pcs, [entry_pc]);
        let trap = &entry.native().artifact.code.traps[0];
        assert_eq!(trap.instruction_offset as u64, operation_pc);
        assert_eq!(trap.reason, "integer overflow");
        assert_source_origin(entry.program(), id, operation_pc, source, expression);

        assert_eq!(
            invoke(&entry, Cancel::After(entry_pc)),
            (status, UNWRITTEN, vec![entry_pc])
        );
    }
}

fn word_pc(code: &[DecodedInstruction], opcode: Opcode) -> u64 {
    code.iter()
        .find(|instruction| instruction.opcode == opcode)
        .unwrap_or_else(|| panic!("missing {opcode} in verified compact code"))
        .start_pc as u64
}

fn assert_source_origin(
    program: &VerifiedCompactProgram,
    id: FunctionRef,
    pc: u64,
    source: &str,
    expression: &str,
) {
    let origin = program
        .function(id)
        .unwrap()
        .debug
        .origins
        .iter()
        .find(|origin| u64::from(origin.pc) == pc)
        .unwrap();
    let start = source.find(expression).unwrap() as u32;
    let end = start + expression.len() as u32;
    assert_eq!(
        origin.origin,
        Origin::Source {
            file: 0,
            span: start..end
        }
    );
}

#[test]
fn compact_native_rejects_narrow_integer_despite_its_legacy_carrier() {
    let (program, id) = round_trip(emit_source(NARROW));
    let backend = CraneliftBackend::for_host().unwrap();
    let mut admitted = false;
    // SAFETY: both callbacks use the independent verifier's facts for this exact body.
    let error = unsafe {
        backend.compile_compact_entry(program, id, project, |program, artifact| {
            admitted = true;
            admit(program, artifact)
        })
    }
    .unwrap_err();
    assert!(error.is_unsupported());
    assert!(error.diagnostics[0].message.contains("i16"), "{error:?}");
    assert!(
        !admitted,
        "ineligible input reached native descriptor admission"
    );
}
