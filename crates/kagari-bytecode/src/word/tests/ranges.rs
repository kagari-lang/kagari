use kagari_types::range::RangeKind;

use super::{CompactOp, DecodeError, Opcode, Operands, decode_at, golden};

#[test]
fn range_words_distinguish_present_zero_from_absence_and_keep_import_and_layout_separate() {
    golden(
        Opcode::MakeRange,
        Opcode::MakeRange,
        Operands::MakeRange {
            dst: 1,
            start: None,
            end: Some(0),
            kind: RangeKind::ToInclusive,
        },
        &[[0x5f, 1, 0, 0], [6, 0, 0, 0]],
    );
    golden(
        Opcode::RangeBound,
        Opcode::RangeBound,
        Operands::RangeBound {
            dst: 1,
            range: 256,
            upper: 2,
            import: 0x4321,
            layout: 0x8765,
        },
        &[[0, 0, 1, 0], [0x60, 1, 0, 2], [0x21, 0x43, 0x65, 0x87]],
    );
}

#[test]
fn range_constructor_rejects_dirty_absent_lanes_and_impossible_shape_bits() {
    for (lanes, mask, error) in [
        (
            [0x5f, 0, 7, 0],
            2,
            DecodeError::DirtyLane {
                lane: 'B',
                wide: false,
            },
        ),
        (
            [0x5f, 0, 0, 0],
            5,
            DecodeError::ReservedExtensionBits {
                opcode: Opcode::MakeRange,
            },
        ),
        (
            [0x5f, 0, 0, 0],
            8,
            DecodeError::ReservedExtensionBits {
                opcode: Opcode::MakeRange,
            },
        ),
    ] {
        assert_eq!(
            decode_at(&[CompactOp::from_le_bytes(lanes), CompactOp(mask)], 0),
            Err(error)
        );
    }
    let words = [
        CompactOp::from_le_bytes([0, 0, 0, 1]),
        CompactOp(0x5f),
        CompactOp(1),
    ];
    assert_eq!(
        decode_at(&words, 0),
        Err(DecodeError::DirtyLane {
            lane: 'C',
            wide: true
        })
    );
}
