//! Use the same scalar projection as the source-free JIT integer tests.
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
use kagari_source::source::SourceFile;
use std::collections::BTreeMap;

const INTEGERS: &str =
    include_str!("../../../../crates/kagari/tests/fixtures/embedding/jit/scalar-integers.kgr");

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
        let bytes = source::export(&checked, options)
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
        let (verified, text) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(text.is_none());
        let mut selected = project_image(&verified, CallPolicy::Canonical, &cancel).unwrap();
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
        let (library, _) = windows::compile(dir.path(), &selected, &cancel);
        let program = core_engine(&cancel)
            .unwrap()
            .link(verified, &cancel)
            .unwrap();
        let mut actor = program.runtime(Default::default());

        macro_rules! compare {
            ($name:literal, ($($ty:ty = $value:expr),+) -> $result:ty) => {{
                let handle = program.bind::<($($ty,)+), $result>($name).unwrap();
                let words = [$({
                    let arg: $ty = $value;
                    arg as u64
                }),+];
                let (status, output, pc) =
                    invoke(&library, wires[$name], &words, &mut Probe::default());
                match actor.call(handle, ($($value,)+)) {
                    Ok(value) => assert_eq!((status, output), (JIT_STATUS_OK, value as u64), $name),
                    Err(error) => assert_fault(error, status, output, pc),
                }
            }};
        }

        compare!("add_byte", (u8 = 255, u8 = 1) -> u8);
        compare!("negate_byte", (i8 = i8::MIN) -> i8);
        compare!("sub_word", (i16 = i16::MIN, i16 = 1) -> i16);
        compare!("sub_unsigned_word", (u16 = 0, u16 = 1) -> u16);
        compare!("mul_wide", (u64 = 1 << 63, u64 = 2) -> u64);
        compare!("signed_div_rem", (i64 = i64::MIN, i64 = -1, bool = true) -> i64);
        compare!("unsigned_div_rem", (u64 = u64::MAX, u64 = 3, bool = false) -> u64);
        compare!("unsigned_less", (u32 = u32::MAX, u32 = 1) -> bool);
        compare!("divisibility", (u32 = 14, u64 = 3) -> bool);
        compare!("bitwise_mix", (u32 = 4, u32 = 3, u8 = 33) -> u32);
        compare!("signed_shift", (i8 = -128, i16 = 9) -> i8);
        compare!("shift_update", (i64 = -(1 << 32)) -> u8);
        compare!("unsigned_shift", (u64 = 1 << 63, u64 = u64::MAX) -> u64);
        compare!("narrow", (u64 = 255) -> i8);
        compare!("widen_signed", (i16 = -2) -> u64);
        compare!("bool_to_byte", (bool = true) -> u8);
        assert_eq!(actor.jit_entries(), 0);
    }
}
