//! Execute only this repository's fixed fixture, never a user-supplied module.
mod banks;
mod numeric;
mod windows;

use super::{Unsupported, emit_ir, project_image};
use kagari::engine::{
    core_engine,
    source::{self, ArtifactOptions, SourceSession},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, word::Opcode};
use kagari_core_image::PAIR;
use kagari_exec::{
    abi::native_call::{EXECUTION_CANCELLATION, JIT_STATUS_CANCELLED, JIT_STATUS_OK},
    ids::FunctionRef,
    jit::{JIT_STATUS_TAIL, JitBody, JitEntryFn, JitTrap, JitTrapOrigin, JitVmCtx, PollSite},
    native_bundle::symbol,
};
use kagari_runtime::{
    compact::ExecutionError, error::RuntimeErrorKind, native::bundled::installation::compact,
};
use kagari_source::source::SourceFile;
use kagari_types::arithmetic::OverflowPolicy;
use libloading::Library;
use std::{ffi::c_void, ptr, sync::atomic::AtomicBool};

static REQUESTED: AtomicBool = AtomicBool::new(true);

#[derive(Default)]
struct Probe {
    site: Option<usize>,
    count: usize,
    origin: u64,
    calls: Vec<(usize, Vec<u64>)>,
    reply: Option<(usize, i32, u64)>,
    cancel: bool,
    cancel_at: Option<usize>,
}

unsafe extern "C" fn poll(runtime: *mut c_void, site: usize) -> i32 {
    // SAFETY: invoke lends its probe exclusively for this synchronous call.
    let probe = unsafe { &mut *runtime.cast::<Probe>() };
    probe.site = Some(site);
    probe.count += 1;
    if probe.cancel || probe.cancel_at == Some(probe.count) {
        JIT_STATUS_CANCELLED
    } else {
        JIT_STATUS_OK
    }
}

unsafe extern "C" fn call(runtime: *mut c_void, pc: usize, args: *const u64, out: *mut u64) -> i32 {
    // SAFETY: invoke lends the probe and the fixture's verified arguments
    // for this synchronous callback. A successful scalar reply has one word.
    let probe = unsafe { &mut *runtime.cast::<Probe>() };
    let Some((count, status, value)) = probe.reply else {
        return -1;
    };
    if args.is_null() {
        return -1;
    }
    let snapshot = unsafe { std::slice::from_raw_parts(args, count) };
    probe.calls.push((pc, snapshot.to_vec()));
    if status == JIT_STATUS_OK {
        unsafe { out.write(value) };
    }
    status
}

unsafe extern "C" fn unexpected_remember(_: *mut c_void, _: *mut u8) {
    unreachable!("this fixture has no mutable old objects")
}

unsafe extern "C" fn unexpected_effect(_: *mut c_void, _: usize) -> i32 {
    -1
}

const UNTOUCHED: u64 = 0xfeed_face_beef_cafe;

fn assert_fault(error: ExecutionError, status: i32, output: u64, pc: usize) {
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let trap = match error.to_string().as_str() {
        "integer overflow" => JitTrap::Overflow,
        "integer division by zero" => JitTrap::DivideByZero,
        "integer remainder by zero" => JitTrap::RemainderByZero,
        "integer shift out of range" => JitTrap::ShiftOutOfRange,
        _ => panic!("{error}"),
    };
    assert_eq!(
        JitTrap::from_status(status),
        Some((trap, error.location().unwrap().word_pc()))
    );
    assert_eq!((output, pc), (UNTOUCHED, usize::MAX));
}

fn invoke(library: &Library, wire: usize, words: &[u64], probe: &mut Probe) -> (i32, u64, usize) {
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(probe).cast(),
        poll,
        call,
        unexpected_effect,
        unexpected_remember,
    );
    ctx.cancel_flag = &REQUESTED;
    let mut output = UNTOUCHED;
    // SAFETY: each fixed fixture supplies its exact scalar ingress and
    // one result word to the Compact entry. Storage outlives the call.
    let status = unsafe {
        let entry = library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap();
        entry(&mut ctx, words.as_ptr(), &mut output)
    };
    probe.origin = ctx.trap_origin;
    (status, output, ctx.return_pc)
}

const SCALAR: &str = include_str!("../../tests/fixtures/llvm/scalar.kgr");

fn scalar_bodies(cancel: &CancellationToken) -> Vec<Option<JitBody>> {
    let session = SourceSession::core(None, cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///scalar.kgr", SCALAR))
        .unwrap();
    let verified = source::prepare(&checked, &Default::default()).unwrap();
    project_image(&verified, cancel).unwrap()
}

#[test]
fn sparse_selection_preserves_wire_ids_and_cancellation_is_fatal() {
    let cancel = CancellationToken::default();
    let mut bodies = scalar_bodies(&cancel);
    bodies[1] = None;
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    assert_eq!(module.selected, [true, false, true]);
    let exports: Vec<_> = module
        .ir
        .lines()
        .filter_map(|line| line.strip_prefix("define i32 @"))
        .map(|line| line.split_once('(').unwrap().0)
        .collect();
    assert_eq!(exports, [symbol(0), symbol(2)]);
    cancel.cancel();
    assert!(
        !emit_ir(&bodies, Unsupported::Interpret, &cancel)
            .unwrap_err()
            .is_unsupported()
    );
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn stripped_scalar_execution() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///scalar.kgr", SCALAR))
        .unwrap();
    for policy in [OverflowPolicy::Checked, OverflowPolicy::Wrapping] {
        let mut options = ArtifactOptions::default();
        options.lowering.overflow = policy;
        let bytes = source::export(&checked, options)
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
        let artifact = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
        let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
        let selected = project_image(artifact.program(), &cancel).unwrap();
        let module = emit_ir(&selected, Unsupported::Reject, &cancel).unwrap();
        assert_eq!(
            module.ir.matches("load atomic i8").count(),
            usize::from(EXECUTION_CANCELLATION)
        );
        let (library, bounds, _) = windows::compile(dir.path(), &module, &cancel);
        assert_eq!(bounds[0].unwrap() > 16, EXECUTION_CANCELLATION);
        assert_eq!(&bounds[1..], &[Some(16), Some(16)]);
        let (verified, text) = artifact.into_parts();
        assert!(text.is_none());
        let oracles = ["compute", "ratio", "remain"].map(|name| {
            let wire = verified
                .program()
                .functions
                .iter()
                .position(|function| function.identity.declaration.name() == Some(name))
                .unwrap();
            let ops = verified.instructions(FunctionRef::new(wire)).unwrap();
            let returns: Vec<_> = ops
                .iter()
                .filter(|op| op.opcode == Opcode::ReturnScalar)
                .map(|op| op.start_pc)
                .collect();
            let edge = ops
                .iter()
                .find(|op| op.opcode == Opcode::ForLoopI32)
                .map(|op| op.start_pc);
            (wire, name, returns, edge)
        });
        let engine = core_engine(&cancel).unwrap();
        let program = engine.link(verified, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        for (wire, name, returns, edge) in oracles {
            let handle = program.bind::<(i32, i32), i32>(name).unwrap();
            let cases: &[(i32, i32)] = match name {
                "compute" => &[
                    (-1, 1),
                    (-1, i32::MIN),
                    (0, i32::MAX),
                    (1, i32::MAX),
                    (2, i32::MAX),
                    (4, 2),
                ],
                "ratio" | "remain" => &[(-9, 2), (7, 0), (i32::MIN, -1)],
                _ => panic!("unexpected function {name}"),
            };
            for &args in cases {
                let mut probe = Probe::default();
                let (status, output, pc) =
                    invoke(&library, wire, &[args.0 as u64, args.1 as u64], &mut probe);
                match actor.call(handle, args) {
                    Ok(value) => {
                        let last = name == "compute" && args.0 >= 0;
                        assert_eq!(
                            (status, output, pc),
                            (JIT_STATUS_OK, value as u64, returns[usize::from(last)])
                        );
                    }
                    Err(error) => assert_fault(error, status, output, pc),
                }
                let taken = if name == "compute" && EXECUTION_CANCELLATION {
                    (args.0 - 1).max(0) as usize
                } else {
                    0
                };
                assert_eq!(probe.count, taken);
            }
            if name == "compute" && EXECUTION_CANCELLATION {
                let mut probe = Probe {
                    cancel: true,
                    ..Default::default()
                };
                assert_eq!(
                    invoke(&library, wire, &[2, i32::MAX as u64], &mut probe),
                    (JIT_STATUS_CANCELLED, UNTOUCHED, usize::MAX)
                );
                assert_eq!(probe.count, 1);
                assert_eq!(
                    probe.site,
                    PollSite::ForLoopBackEdge(edge.unwrap()).encode()
                );
            }
        }
        assert_eq!(actor.jit_entries(), 0);
    }
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn private_scalar_calls() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///calls.kgr",
            include_str!("../../../crates/kagari/tests/fixtures/embedding/jit/mixed-calls.kgr"),
        ))
        .unwrap();
    let bytes = source::export(
        &checked,
        ArtifactOptions::default().with_overflow_checks(true),
    )
    .unwrap()
    .to_bytes(&cancel)
    .unwrap();
    let (verified, text) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(text.is_none());
    let bodies = project_image(&verified, &cancel).unwrap();
    let mut module = emit_ir(&bodies, Unsupported::Interpret, &cancel).unwrap();
    let wire = |name| {
        verified
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap()
    };
    assert!(module.selected[wire("middle")]);
    let mut sparse = bodies;
    sparse[wire("middle")] = None;
    let partial = emit_ir(&sparse, Unsupported::Interpret, &cancel).unwrap();
    assert!(!partial.selected[wire("middle")] && partial.selected[wire("caller")]);
    for name in ["non_tail", "amplify", "caller"] {
        assert!(module.selected[wire(name)], "{name}");
    }
    let [leaf, middle, outer] = ["checked", "twice", "thrice"].map(wire);
    for id in [leaf, middle, outer] {
        assert!(module.selected[id]);
    }
    let ops = verified.instructions(FunctionRef::new(outer)).unwrap();
    let caller_pc = ops
        .iter()
        .find(|op| op.opcode == Opcode::CallDirect)
        .unwrap()
        .start_pc;
    let middle_pc = verified
        .instructions(FunctionRef::new(middle))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::CallDirect)
        .unwrap()
        .start_pc;
    let return_pc = ops
        .iter()
        .find(|op| op.opcode == Opcode::ReturnScalar)
        .unwrap()
        .start_pc;
    let identity = verified.program().functions[leaf].identity.clone();
    let program = core_engine(&cancel)
        .unwrap()
        .link(verified, &cancel)
        .unwrap();
    let mut actor = program.runtime(Default::default());
    let handle = program.bind::<(i32, i32), i32>("thrice").unwrap();
    for preserve in [false, true] {
        if preserve {
            // Force the same DAG to retain real machine calls regardless of O2's budget.
            module.ir = module
                .ir
                .lines()
                .map(|line| {
                    if line.starts_with("define internal fastcc") {
                        line.replace(") nounwind", ") noinline nounwind")
                    } else {
                        line.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
        let (library, bounds, sizes) = windows::compile(dir.path(), &module, &cancel);
        if preserve {
            let frame = |name: &str| {
                sizes
                    .lines()
                    .find_map(|row| {
                        let (key, value) = row.split_once(',')?;
                        (key == name).then(|| value.parse::<u32>().unwrap())
                    })
                    .unwrap()
            };
            // Both physical entries reach twice -> checked. The shorter
            // direct path to checked must not mask that longer path.
            let nested =
                frame(&format!("kagari_core_{middle}")) + frame(&format!("kagari_core_{leaf}"));
            for id in [outer, middle] {
                assert_eq!(bounds[id], Some(frame(&symbol(id as u32)) + nested + 4 * 8));
            }
        }
        if EXECUTION_CANCELLATION {
            // Neither the caller nor its terminal child needs a Runtime
            // transfer. A nested poll must relay the child's exact origin.
            for (count, site) in [(1, caller_pc), (2, middle_pc | PollSite::UNFRAMED)] {
                let mut probe = Probe {
                    cancel_at: Some(count),
                    ..Default::default()
                };
                assert_eq!(
                    invoke(&library, outer, &[5, 11], &mut probe),
                    (JIT_STATUS_CANCELLED, UNTOUCHED, usize::MAX)
                );
                assert!(probe.calls.is_empty());
                assert_eq!((probe.count, probe.site), (count, Some(site)));
                assert_eq!(
                    JitTrapOrigin::decode(probe.origin),
                    (count == 2).then_some(JitTrapOrigin {
                        body: middle as u32,
                        caller_pc: caller_pc as u32
                    })
                );
            }
        }
        let mut probe = Probe::default();
        for (x, y) in [(i32::MAX, 0), (1, 0)] {
            let error = actor.call(handle, (x, y)).unwrap_err();
            assert_eq!(error.location().unwrap().function(), &identity);
            let (status, out, pc) = invoke(&library, outer, &[x as u64, y as u64], &mut probe);
            assert_fault(error, status, out, pc);
            assert_eq!(
                JitTrapOrigin::decode(probe.origin),
                Some(JitTrapOrigin {
                    body: leaf as u32,
                    caller_pc: caller_pc as u32
                })
            );
        }
        assert_eq!(actor.call(handle, (5, 11)).unwrap(), 4);
        assert_eq!(
            invoke(&library, outer, &[5, 11], &mut probe),
            (JIT_STATUS_OK, 4, return_pc)
        );
        assert!(probe.calls.is_empty());
        // Two short-circuiting failures at the first leaf, then four
        // successful calls through the original three-body DAG.
        assert_eq!(
            (probe.origin, probe.count),
            (0, usize::from(EXECUTION_CANCELLATION) * 8)
        );
    }
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn admitted_scalar_restarts() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///tail.kgr",
            include_str!("../../../crates/kagari-compiler/tests/fixtures/compact-tail.kgr"),
        ))
        .unwrap();
    let verified = source::prepare(&checked, &Default::default()).unwrap();
    let bodies = project_image(&verified, &cancel).unwrap();
    let module = emit_ir(&bodies, Unsupported::Interpret, &cancel).unwrap();
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    let site = |name| {
        let id = verified
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap();
        assert!(module.selected[id]);
        let pc = verified
            .instructions(FunctionRef::new(id))
            .unwrap()
            .iter()
            .find(|op| op.opcode == Opcode::CallDirect)
            .unwrap()
            .start_pc;
        (id, pc)
    };
    let (ordinary, pc) = site("after_call");
    let mut probe = Probe {
        reply: Some((1, JIT_STATUS_OK, 4)),
        ..Default::default()
    };
    let (status, out, _) = invoke(&library, ordinary, &[5], &mut probe);
    assert_eq!((status, out), (JIT_STATUS_OK, 5));
    assert_eq!(probe.calls, [(pc, vec![4])]);
    let (tail, pc) = site("rotate");
    let words = [100_001, 5, (-9i32) as u64];
    let mut probe = Probe {
        reply: Some((3, JIT_STATUS_TAIL, 0)),
        ..Default::default()
    };
    let (status, out, _) = invoke(&library, tail, &words, &mut probe);
    assert_eq!((status, out), (JIT_STATUS_OK, (-14i32) as u64));
    assert_eq!(probe.calls, [(pc, vec![100_000, words[2], words[1]])]);
    assert_eq!(
        probe.count,
        if EXECUTION_CANCELLATION { 100_000 } else { 0 }
    );
    if EXECUTION_CANCELLATION {
        probe.cancel = true;
        probe.count = 0;
        probe.calls.clear();
        assert_eq!(
            invoke(&library, tail, &words, &mut probe),
            (JIT_STATUS_CANCELLED, UNTOUCHED, usize::MAX)
        );
        assert_eq!(probe.calls.len(), 1);
        assert_eq!(
            (probe.count, probe.site),
            (1, PollSite::Instruction(pc).encode())
        );
    }
}

#[path = "../../../crates/kagari/tests/support/llvm_reentry.rs"]
mod reentry;

#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn nested_host_reentry_and_stack_exhaustion() {
    reentry::exercise(windows::mount);
}

#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn stripped_captured_generic_interface_and_mixed_enum() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///language.kgr",
            include_str!("../../../crates/kagari/tests/fixtures/aot/language.kgr"),
        ))
        .unwrap();
    let bytes = source::export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let load = || CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let engine = core_engine(&cancel).unwrap();
    let vm = engine.link(load().into_parts().0, &cancel).unwrap();
    let llvm = windows::mount(&engine, load(), &cancel);
    for (program, native) in [(&vm, false), (&llvm, true)] {
        let mut actor = program.runtime(Default::default());
        let run = program.bind::<(bool, i32), i32>("run").unwrap();
        let reflected = program.function("run").unwrap();
        assert_eq!(reflected.params().len(), 2);
        let summary = program.bind_struct::<(i32,)>("summary").unwrap();
        let value = actor.call_struct(&summary, (11,)).unwrap();
        actor.collect_idle().unwrap();
        assert_eq!(
            actor
                .reflect_get_field::<i32>(&value, "amount", &cancel)
                .unwrap(),
            42
        );
        actor.start_backend_observation();
        for first in [false, true] {
            assert_eq!(
                actor.call(run, (first, 10)).unwrap(),
                if first { 39 } else { 46 }
            );
        }
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(counts.aot > 0, native, "{counts:?}");
        assert_eq!(counts.interpreted > 0, !native, "{counts:?}");
    }
}

#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn installed_adapter_excludes_transitive_callers_for_a_different_core() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///installed.kgr",
            include_str!("../../../crates/kagari/tests/fixtures/aot/installed.kgr"),
        ))
        .unwrap();
    let bytes = source::export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let separate = CompactArtifact::from_bytes(PAIR.0, &cancel).unwrap();
    let other = compact::install((&separate, PAIR.1), None, &cancel)
        .unwrap()
        .into_engine();
    for (engine, expected) in [(other, 0), (core_engine(&cancel).unwrap(), 1)] {
        let program = windows::mount(
            &engine,
            CompactArtifact::from_bytes(&bytes, &cancel).unwrap(),
            &cancel,
        );
        let mut actor = program.runtime(Default::default());
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(9)
        );
        assert_eq!(actor.aot_entries(), expected);
        assert_eq!(
            actor
                .call(program.bind::<(i32,), i32>("plain").unwrap(), (1,))
                .unwrap(),
            2
        );
        assert_eq!(actor.aot_entries(), expected + 1);
    }
}
