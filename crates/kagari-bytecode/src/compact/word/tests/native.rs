use crate::compact::word::{CompactOp, DecodeError, Opcode, Operands, ResultSlot, decode_at};

use super::golden;

#[test]
fn native_call_word_keeps_import_width_distinct_from_prepared_slot_width() {
    golden(
        Opcode::CallNative,
        Opcode::CallNative,
        Operands::CallNative {
            ref_base: 0x101,
            scalar_base: 0x203,
            result: ResultSlot::Ref(0x305),
            import: 0x9876,
        },
        &[[0, 1, 2, 3], [0x5e, 1, 3, 5], [0x76, 0x98, 0, 2]],
    );
    assert_eq!(
        decode_at(&[CompactOp(0x5e), CompactOp(0x1_0000)], 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::CallNative
        }),
    );
}
