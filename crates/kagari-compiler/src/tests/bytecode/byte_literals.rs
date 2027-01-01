//! Mutable byte literal arrays preserve the decoded bytes and allocation site.

use crate::tests::{
    common::{mir_ok, source_free_compact},
    standard,
};
use kagari_bytecode::word::Opcode;
use kagari_exec::ids::FunctionRef;

#[test]
fn byte_literals_keep_fresh_allocations_and_exact_bytes_after_decode() {
    // This fixture deliberately distinguishes raw and escaped byte spellings.
    let source = r##"
        fn main() -> u8 {
            val first = b"\0\xFF";
            val second = b"\0\xFF";
            val empty = b"";
            val other_empty = b"";
            val raw = br#"\xFF{name}"#;
            first[0u64] = 42u8;
            if second[0u64] == 0u8 && second[1u64] == 255u8
                && raw[0u64] == 92u8 && raw[4u64] == 123u8
                && !(empty === other_empty) {
                b'A'
            } else {
                0u8
            }
        }
    "##;
    let cancel = Default::default();
    let verified = source_free_compact(&mir_ok(source), &cancel);
    let main = FunctionRef::new(
        verified
            .program()
            .functions
            .iter()
            .position(|body| body.identity.declaration.name() == Some("main"))
            .unwrap(),
    );
    assert_eq!(
        verified
            .instructions(main)
            .unwrap()
            .iter()
            .filter(|op| op.opcode == Opcode::MakeArrayScalar)
            .count(),
        5
    );
    // The standard capture compiles the whole Core, Alloc and Std closure,
    // so the product links against the standard installation.
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let result = linked
        .runtime(Default::default())
        .run_entry_with_cancel(&cancel)
        .unwrap();
    assert_eq!(result.scalar::<u8>(), Some(b'A'));
}
