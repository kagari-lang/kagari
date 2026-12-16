//! Use the same scalar projection as the source-free JIT numeric tests.
use super::{Probe, assert_fault, invoke, windows};
use kagari::engine::{
    core_engine,
    source::{self, ArtifactOptions, SourceSession},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::{CallPolicy, project_image},
};
use kagari_exec::abi::native_call::JIT_STATUS_OK;
use kagari_runtime::compact::{Program, Runtime, Scalar};
use kagari_source::source::SourceFile;
use libloading::Library;
use std::collections::BTreeMap;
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
    fn load(artifact: CompactArtifact, cancel: &CancellationToken) -> Self {
        let bytes = artifact.to_bytes(cancel).unwrap();
        let (verified, text) = CompactArtifact::from_bytes(&bytes, cancel)
            .unwrap()
            .into_parts();
        assert!(text.is_none());
        let mut selected = project_image(&verified, CallPolicy::Canonical, cancel).unwrap();
        let mut wires = BTreeMap::new();
        for (i, function) in verified.program().functions.iter().enumerate() {
            let name = function.identity.declaration.name().unwrap();
            if name == "hash_widths" {
                // Hashing has its own helper ABI and no arithmetic oracle here.
                selected[i] = None;
            } else {
                wires.insert(name.to_owned(), i);
            }
        }
        let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
        let (library, _) = windows::compile(dir.path(), &selected, cancel);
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
        let mut pair = Pair::load(source::export(&checked, options).unwrap(), &cancel);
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
