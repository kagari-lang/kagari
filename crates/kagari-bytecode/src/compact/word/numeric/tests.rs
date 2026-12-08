use super::{NumericBinaryOp, NumericOp};
use crate::compact::word::{CompactOp, DecodeError, Opcode, Operands, decode_at, tests::golden};
use kagari_exec::numeric_exec::NumericConversion;
use kagari_types::scalar::BuiltinType::{I8, U16};

#[test]
fn numeric_escape_words_keep_typed_subops_out_of_wide_lanes() {
    for (op, rhs, primary, extension) in [
        (NumericOp::Neg(I8), None, [0x58, 1, 2, 0], [0, 1, 0, 0]),
        (
            NumericOp::Convert(NumericConversion {
                source: I8,
                target: U16,
            }),
            None,
            [0x59, 1, 2, 0],
            [0, 1, 6, 0],
        ),
        (
            NumericOp::Binary {
                op: NumericBinaryOp::Shr,
                input: I8,
                rhs: U16,
            },
            Some(3),
            [0x5a, 1, 2, 3],
            [9, 1, 6, 0],
        ),
    ] {
        golden(
            op.opcode(),
            op.opcode(),
            Operands::Numeric {
                dst: 257,
                lhs: 2,
                rhs,
                op,
            },
            &[[0, 1, 0, 0], primary, extension],
        );
    }
    let decode = |primary, ext| {
        decode_at(
            &[
                CompactOp::from_le_bytes(primary),
                CompactOp::from_le_bytes(ext),
            ],
            0,
        )
    };
    assert_eq!(
        decode([0x58, 1, 2, 3], [0, 1, 0, 0]),
        Err(DecodeError::DirtyLane {
            lane: 'C',
            wide: false
        })
    );
    assert_eq!(
        decode([0x59, 1, 2, 0], [0, 1, 6, 1]),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::NumericConvert
        })
    );
    assert_eq!(
        decode([0x5a, 1, 2, 3], [9, 1, 0xff, 0]),
        Err(DecodeError::InvalidFlags {
            opcode: Opcode::NumericBinary,
            flags: 0xff
        })
    );
}
