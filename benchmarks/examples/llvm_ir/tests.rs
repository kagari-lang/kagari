//! Execute only this repository's fixed fixture, never a user-supplied module.
use super::{CallPolicy, emit_ir, module, project_image};
use kagari::engine::{
    core_engine,
    source::{self, ArtifactOptions, SourceSession},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, word::Opcode};
use kagari_exec::{
    abi::native_call::{EXECUTION_CANCELLATION, JIT_STATUS_CANCELLED, JIT_STATUS_OK},
    ids::FunctionRef,
    jit::{JitEntryFn, JitTrap, JitVmCtx, PollSite},
    native_bundle::symbol,
};
use kagari_runtime::error::RuntimeErrorKind;
use kagari_source::source::SourceFile;
use kagari_types::arithmetic::OverflowPolicy;
use libloading::Library;
use std::{env, ffi::c_void, fs, path::Path, process::Command, ptr};

fn compile(dir: &Path, ir: String) -> Library {
    let bin = env::var_os("KAGARI_LLVM_BIN").expect("path to LLVM 22.1.8 bin");
    let tool = |name: &str, args: &[&str]| {
        assert!(
            Command::new(Path::new(&bin).join(name))
                .current_dir(dir)
                .args(args)
                .status()
                .unwrap()
                .success(),
            "{name}"
        );
    };
    fs::write(dir.join("scalar.ll"), ir).unwrap();
    tool(
        "opt",
        &[
            "-verify-each",
            "-passes=default<O2>",
            "-S",
            "scalar.ll",
            "-o",
            "checked.ll",
        ],
    );
    if cfg!(all(
        target_os = "windows",
        target_arch = "x86_64",
        target_env = "msvc"
    )) {
        tool(
            "llc",
            &[
                "-mcpu=x86-64",
                "-mattr=+sse2",
                "-O2",
                "-filetype=obj",
                "checked.ll",
                "-o",
                "scalar.obj",
            ],
        );
        tool(
            "lld-link",
            &[
                "/dll",
                "/noentry",
                "/nodefaultlib",
                "/machine:x64",
                "/noimplib",
                "/out:scalar.dll",
                "/export:kagari_compact_0",
                "/export:kagari_compact_1",
                "/export:kagari_compact_2",
                "scalar.obj",
            ],
        );
    } else {
        // Retarget only the test module to the local 64-bit C ABI.
        tool(
            "clang",
            &[
                "-O2",
                "-shared",
                "-Wno-override-module",
                "checked.ll",
                "-o",
                "scalar.dll",
            ],
        );
    }
    // SAFETY: the library is built locally from the fixed scalar fixture
    // inside a fresh private directory and has no user-defined constructors.
    unsafe { Library::new(dir.join("scalar.dll")).unwrap() }
}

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

fn invoke(
    library: &Library,
    wire: usize,
    args: (i32, i32),
    probe: &mut Probe,
) -> (i32, u64, usize) {
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(probe).cast(),
        poll,
        unexpected_call,
        unexpected_effect,
    );
    let mut output = UNTOUCHED;
    let words = [args.0 as u64, args.1 as u64];
    // SAFETY: every fixture export uses the Compact entry ABI, two i32
    // arguments and one scalar result. All storage outlives the call.
    let status = unsafe {
        let entry = library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap();
        entry(&mut ctx, words.as_ptr(), &mut output)
    };
    (status, output, ctx.return_pc)
}

const SCALAR: &str = include_str!("../../tests/fixtures/llvm/scalar.kgr");

#[test]
fn sparse_selection_preserves_wire_ids_and_cancellation_is_fatal() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///scalar.kgr", SCALAR))
        .unwrap();
    let verified = source::prepare(&checked, &Default::default()).unwrap();
    let mut bodies = project_image(&verified, CallPolicy::Canonical, &cancel).unwrap();
    bodies[1] = None;
    let ir = emit_ir(&bodies, &cancel).unwrap();
    let exports: Vec<_> = ir
        .lines()
        .filter_map(|line| line.strip_prefix("define i32 @"))
        .map(|line| line.split_once('(').unwrap().0)
        .collect();
    assert_eq!(exports, [symbol(0), symbol(2)]);
    cancel.cancel();
    assert!(!emit_ir(&bodies, &cancel).unwrap_err().is_unsupported());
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
        let library = compile(dir.path(), module(&artifact, &cancel).unwrap());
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
                let (status, output, pc) = invoke(&library, wire, args, &mut probe);
                match actor.call(handle, args) {
                    Ok(value) => {
                        let last = name == "compute" && args.0 >= 0;
                        assert_eq!(
                            (status, output, pc),
                            (JIT_STATUS_OK, value as u64, returns[usize::from(last)])
                        );
                    }
                    Err(error) => {
                        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
                        let trap = match error.to_string().as_str() {
                            "integer overflow" => JitTrap::Overflow,
                            "integer division by zero" => JitTrap::DivideByZero,
                            "integer remainder by zero" => JitTrap::RemainderByZero,
                            _ => panic!("{error}"),
                        };
                        assert_eq!(
                            JitTrap::from_status(status),
                            Some((trap, error.location().unwrap().word_pc()))
                        );
                        assert_eq!((output, pc), (UNTOUCHED, usize::MAX));
                    }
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
                    invoke(&library, wire, (2, i32::MAX), &mut probe),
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
