//! Execute only this repository's fixed fixture, never a user-supplied module.
mod numeric;
mod windows;

use super::{CallPolicy, Unsupported, emit_ir, project_image};
use kagari::engine::{
    core_engine,
    source::{self, ArtifactOptions, SourceSession},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, word::Opcode};
use kagari_exec::{
    abi::native_call::{EXECUTION_CANCELLATION, JIT_STATUS_CANCELLED, JIT_STATUS_OK},
    ids::FunctionRef,
    jit::{JitBody, JitEntryFn, JitTrap, JitVmCtx, PollSite},
    native_bundle::symbol,
};
use kagari_runtime::{compact::ExecutionError, error::RuntimeErrorKind};
use kagari_source::source::SourceFile;
use kagari_types::arithmetic::OverflowPolicy;
use libloading::Library;
use std::{ffi::c_void, ptr};

#[derive(Default)]
struct Probe {
    site: Option<usize>,
    count: usize,
    cancel: bool,
}

unsafe extern "C" fn poll(runtime: *mut c_void, site: usize) -> i32 {
    // SAFETY: invoke lends its probe exclusively for this synchronous call.
    let probe = unsafe { &mut *runtime.cast::<Probe>() };
    probe.site = Some(site);
    probe.count += 1;
    if probe.cancel {
        JIT_STATUS_CANCELLED
    } else {
        JIT_STATUS_OK
    }
}

unsafe extern "C" fn unexpected_call(_: *mut c_void, _: usize, _: *const u64, _: *mut u64) -> i32 {
    -1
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
        unexpected_call,
        unexpected_effect,
    );
    let mut output = UNTOUCHED;
    // SAFETY: each fixed fixture supplies its exact scalar ingress and
    // one result word to the Compact entry. Storage outlives the call.
    let status = unsafe {
        let entry = library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap();
        entry(&mut ctx, words.as_ptr(), &mut output)
    };
    (status, output, ctx.return_pc)
}

const SCALAR: &str = include_str!("../../tests/fixtures/llvm/scalar.kgr");

fn scalar_bodies(cancel: &CancellationToken) -> Vec<Option<JitBody>> {
    let session = SourceSession::core(None, cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///scalar.kgr", SCALAR))
        .unwrap();
    let verified = source::prepare(&checked, &Default::default()).unwrap();
    project_image(&verified, CallPolicy::Canonical, cancel).unwrap()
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
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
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
        let selected = project_image(artifact.program(), CallPolicy::Canonical, &cancel).unwrap();
        let (library, bounds) = windows::compile(dir.path(), &selected, &cancel);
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
                    Some(PollSite::ForLoopBackEdge(edge.unwrap()).encode())
                );
            }
        }
        assert_eq!(actor.jit_entries(), 0);
    }
}
