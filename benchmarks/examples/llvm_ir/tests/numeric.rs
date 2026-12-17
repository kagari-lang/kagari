//! Use the same scalar projection as the source-free JIT numeric tests.
use super::{Probe, UNTOUCHED, Unsupported, assert_fault, emit_ir, invoke, windows};
use kagari::engine::{
    core_engine,
    source::{self, ArtifactOptions, SourceSession},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::{CallPolicy, project_image},
};
use kagari_exec::{
    abi::native_call::{EXECUTION_CANCELLATION, JIT_STATUS_CANCELLED, JIT_STATUS_OK},
    ids::FunctionRef,
    jit::PollSite,
};
use kagari_runtime::compact::{Program, Runtime, Scalar};
use kagari_source::source::SourceFile;
use libloading::Library;
use std::{collections::BTreeMap, fmt::Write};
use tempfile::TempDir;

const INTEGERS: &str =
    include_str!("../../../../crates/kagari/tests/fixtures/embedding/jit/scalar-integers.kgr");

const FLOATS: &str =
    include_str!("../../../../crates/kagari/tests/fixtures/embedding/jit/scalar-floats.kgr");

struct Pair {
    library: Library,
    _dir: TempDir,
    program: Program,
    actor: Runtime,
    wires: BTreeMap<String, usize>,
}

impl Pair {
    fn load(artifact: CompactArtifact, omit: &[&str], cancel: &CancellationToken) -> Self {
        let bytes = artifact.to_bytes(cancel).unwrap();
        let (verified, text) = CompactArtifact::from_bytes(&bytes, cancel)
            .unwrap()
            .into_parts();
        assert!(text.is_none());
        let selected = project_image(&verified, CallPolicy::Canonical, cancel).unwrap();
        let mut wires = BTreeMap::new();
        for (i, function) in verified.program().functions.iter().enumerate() {
            let name = function.identity.declaration.name().unwrap();
            if !omit.contains(&name) {
                wires.insert(name.to_owned(), i);
            }
        }
        let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
        let module = emit_ir(&selected, Unsupported::Interpret, cancel).unwrap();
        let (library, bounds, _) = windows::compile(dir.path(), &module, cancel);
        for (i, function) in verified.program().functions.iter().enumerate() {
            let name = function.identity.declaration.name().unwrap();
            assert_eq!(bounds[i].is_some(), !omit.contains(&name), "{name}");
        }
        let program = core_engine(cancel).unwrap().link(verified, cancel).unwrap();
        let actor = program.runtime(Default::default());
        Self {
            library,
            _dir: dir,
            program,
            actor,
            wires,
        }
    }
}

macro_rules! compare {
    ($pair:ident, $name:literal, ($($ty:ty = $value:expr),+) -> $result:ty) => {{
        let handle = $pair.program.bind::<($($ty,)+), $result>($name).unwrap();
        let words = [$({
            let arg: $ty = $value;
            arg.encode()
        }),+];
        let (status, output, pc) =
            invoke(&$pair.library, $pair.wires[$name], &words, &mut Probe::default());
        match $pair.actor.call(handle, ($($value,)+)) {
            Ok(value) => assert_eq!((status, output), (JIT_STATUS_OK, value.encode()), $name),
            Err(error) => assert_fault(error, status, output, pc),
        }
    }};
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn integer_domains() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///integers.kgr", INTEGERS))
        .unwrap();
    for checks in [true, false] {
        let options = ArtifactOptions::default().with_overflow_checks(checks);
        let mut pair = Pair::load(
            source::export(&checked, options).unwrap(),
            // Polled hashing projects the original Runtime effect.
            // The nonpolling scalar hash is outside LLVM coverage.
            if EXECUTION_CANCELLATION {
                &[]
            } else {
                &["hash_widths"]
            },
            &cancel,
        );
        compare!(pair, "add_byte", (u8 = 255, u8 = 1) -> u8);
        compare!(pair, "negate_byte", (i8 = i8::MIN) -> i8);
        compare!(pair, "sub_word", (i16 = i16::MIN, i16 = 1) -> i16);
        compare!(pair, "sub_unsigned_word", (u16 = 0, u16 = 1) -> u16);
        compare!(pair, "mul_wide", (u64 = 1 << 63, u64 = 2) -> u64);
        compare!(pair, "signed_div_rem", (i64 = i64::MIN, i64 = -1, bool = true) -> i64);
        compare!(pair, "unsigned_div_rem", (u64 = u64::MAX, u64 = 3, bool = false) -> u64);
        compare!(pair, "unsigned_less", (u32 = u32::MAX, u32 = 1) -> bool);
        compare!(pair, "divisibility", (u32 = 14, u64 = 3) -> bool);
        compare!(pair, "bitwise_mix", (u32 = 4, u32 = 3, u8 = 33) -> u32);
        compare!(pair, "signed_shift", (i8 = -128, i16 = 9) -> i8);
        compare!(pair, "shift_update", (i64 = -(1 << 32)) -> u8);
        compare!(pair, "unsigned_shift", (u64 = 1 << 63, u64 = u64::MAX) -> u64);
        compare!(pair, "narrow", (u64 = 255) -> i8);
        compare!(pair, "widen_signed", (i16 = -2) -> u64);
        compare!(pair, "bool_to_byte", (bool = true) -> u8);
        assert_eq!(pair.actor.jit_entries(), 0);
    }
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn float_domains() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///floats.kgr", FLOATS))
        .unwrap();
    let mut pair = Pair::load(
        source::export(&checked, Default::default()).unwrap(),
        &[],
        &cancel,
    );
    compare!(pair, "arithmetic_f32", (f32 = 2.5, f32 = 4.0, f32 = -1.0) -> f32);
    compare!(pair, "arithmetic_f32", (f32 = 0.0, f32 = 0.0, f32 = 1.0) -> f32);
    compare!(pair, "reflect", (f64 = 0.0, f64 = -0.0) -> f64);
    compare!(pair, "reflect", (f64 = f64::from_bits(1), f64 = 0.0) -> f64);
    compare!(pair, "remainder_f32", (f32 = -4.0, f32 = 2.0) -> f32);
    compare!(pair, "remainder_f64", (f64 = -f64::MAX, f64 = 3.0) -> f64);
    compare!(pair, "unordered", (f64 = f64::NAN, f64 = 1.0) -> bool);
    compare!(pair, "equal", (f64 = f64::NAN, f64 = f64::NAN) -> bool);
    compare!(pair, "equal", (f64 = -0.0, f64 = 0.0) -> bool);
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -42.75] {
        compare!(pair, "f64_to_i64", (f64 = value) -> i64);
    }
    compare!(pair, "f64_to_u64", (f64 = f64::INFINITY) -> u64);
    compare!(pair, "f64_to_u64", (f64 = -42.75) -> u64);
    compare!(pair, "f32_to_u8", (f32 = 256.0) -> u8);
    compare!(pair, "f64_to_f32", (f64 = 16_777_217.0) -> f32);
    compare!(pair, "f32_to_f64", (f32 = -0.0) -> f64);
    compare!(pair, "i64_to_f64", (i64 = i64::MIN) -> f64);
    let above_halfway = (1u64 << 63) + (1u64 << 39) + 1;
    compare!(pair, "u64_to_f32", (u64 = above_halfway) -> f32);
    assert_eq!(pair.actor.jit_entries(), 0);
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn scalar_dispatch() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///cfg.kgr",
            include_str!("../../../../crates/kagari/tests/fixtures/embedding/jit/scalar-cfg.kgr"),
        ))
        .unwrap();
    let artifact = source::export(&checked, Default::default()).unwrap();
    let wire = artifact
        .program()
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("step_until"))
        .unwrap();
    let back = artifact
        .program()
        .instructions(FunctionRef::new(wire))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::JumpBack)
        .unwrap()
        .start_pc;
    let mut pair = Pair::load(artifact, &[], &cancel);
    if !EXECUTION_CANCELLATION {
        compare!(pair, "selected_count", (i32 = 7, i32 = 2) -> i32);
    }
    for key in [-1, 1, 4, 5, i32::MAX] {
        compare!(pair, "dense_dispatch", (i32 = key, bool = true) -> i32);
    }
    compare!(pair, "dense_dispatch", (i32 = 1, bool = false) -> i32);
    for key in [i32::MIN, -100, -98, 7, 1000] {
        compare!(pair, "sparse_dispatch", (i32 = key) -> i32);
    }
    compare!(pair, "counted_wide", (i64 = 2, i64 = 22) -> i64);
    compare!(pair, "counted_wide", (i64 = i64::MAX, i64 = i64::MAX) -> i64);
    compare!(pair, "until_equal", (i32 = 2, i32 = 8) -> i32);
    compare!(pair, "until_equal", (i32 = i32::MAX - 2, i32 = i32::MAX - 1) -> i32);
    compare!(pair, "step_until", (i32 = 1, i32 = 7, i32 = 2) -> i32);
    if EXECUTION_CANCELLATION {
        let mut probe = Probe {
            cancel: true,
            ..Default::default()
        };
        assert_eq!(
            invoke(&pair.library, wire, &[1, 7, 2], &mut probe),
            (JIT_STATUS_CANCELLED, UNTOUCHED, usize::MAX)
        );
        assert_eq!(probe.site, Some(PollSite::Instruction(back).encode()));
        assert_eq!(probe.count, 1);
    }
    assert_eq!(pair.actor.jit_entries(), 0);
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn multiple_data_columns() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let mut source = String::new();
    // Force adjacent data columns with different element widths. One shared
    // section would give the second reference a nonzero symbol offset.
    for (name, factor) in [("byte", 1), ("word", -5000)] {
        writeln!(source, "pub fn {name}(k: i32) -> i32 {{ val v = match k {{").unwrap();
        for key in -8..=8 {
            writeln!(source, "{key} => {},", (key + 9) * factor).unwrap();
        }
        source.push_str("_ => 13579, }; v + k }\n");
    }
    let checked = session
        .compile_source(SourceFile::new("memory:///columns.kgr", source))
        .unwrap();
    let mut pair = Pair::load(
        source::export(&checked, Default::default()).unwrap(),
        &[],
        &cancel,
    );
    for key in [-9, -8, 0, 8, 9] {
        compare!(pair, "byte", (i32 = key) -> i32);
        compare!(pair, "word", (i32 = key) -> i32);
    }
    assert_eq!(pair.actor.jit_entries(), 0);
}
