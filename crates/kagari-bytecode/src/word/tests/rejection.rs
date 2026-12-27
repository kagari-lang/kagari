use super::{
    CompactOp, DecodeError, EncodeError, MAX_FUNCTION_WORDS, Opcode, Operands, ResultSlot,
    check_function_word_count, decode_at, encode,
};

#[test]
fn malformed_primary_and_wide_encodings_are_rejected() {
    use DecodeError::{
        ChainedWide, DirtyLane, MissingExtension, RedundantWide, TrailingWide, UnknownOpcode,
    };

    let cases: &[(&[u32], DecodeError)] = &[
        (&[0xff], UnknownOpcode { tag: 0xff }),
        (&[0x1c], UnknownOpcode { tag: 0x1c }),
        (&[0x0100, 0x1c], UnknownOpcode { tag: 0x1c }),
        (&[0x0100, 0x5f, 0], UnknownOpcode { tag: 0x5f }),
        (&[0x0100, 0x60, 0], UnknownOpcode { tag: 0x60 }),
        (&[0x0100, 0xfe], UnknownOpcode { tag: 0xfe }),
        (
            &[0x0100, 0x2c],
            MissingExtension {
                opcode: Opcode::MakeFuture,
            },
        ),
        (&[0x0100], TrailingWide),
        (&[0x0100, 0x0200, 0x01], ChainedWide),
        (&[0x00, 0x1b], RedundantWide),
        (
            &[0x0100, 0x18],
            MissingExtension {
                opcode: Opcode::CallDirect,
            },
        ),
        (
            &[0x15],
            MissingExtension {
                opcode: Opcode::JumpIfTrueLong,
            },
        ),
        (
            &[0x0100, 0x19],
            DirtyLane {
                lane: 'A',
                wide: true,
            },
        ),
        (
            &[0x01_0000, 0x02],
            DirtyLane {
                lane: 'B',
                wide: true,
            },
        ), // ABx index.
        (
            &[0x0100_0000, 0x11],
            DirtyLane {
                lane: 'C',
                wide: true,
            },
        ), // AsBx offset.
        (
            &[0x01_0000, 0x1f, 0],
            DirtyLane {
                lane: 'B',
                wide: true,
            },
        ), // Compare immediate.
        (
            &[0x0100_0000, 0x1e, 0],
            DirtyLane {
                lane: 'C',
                wide: true,
            },
        ), // Compare flags.
        (
            &[0x0100_0000, 0x20, 0],
            DirtyLane {
                lane: 'C',
                wide: true,
            },
        ), // Loop immediate.
        (
            &[0x0100_0000, 0x22],
            DirtyLane {
                lane: 'C',
                wide: true,
            },
        ), // Alu immediate.
        (
            &[0x0100_0007],
            DirtyLane {
                lane: 'C',
                wide: false,
            },
        ), // Move reserved C.
        (
            &[0x010f],
            DirtyLane {
                lane: 'A',
                wide: false,
            },
        ), // Jump reserved A.
        (
            &[0x01_0013, 0],
            DirtyLane {
                lane: 'B',
                wide: false,
            },
        ), // Long jump reserved B.
        (
            &[0x0100_0003, 0],
            DirtyLane {
                lane: 'C',
                wide: false,
            },
        ), // LoadConstWide reserved C.
        (
            &[0x0100, 0x28],
            MissingExtension {
                opcode: Opcode::HostGetFieldScalar,
            },
        ),
        (&[0, 0x28, 0x0100], RedundantWide), // Field index does not use Wide.
        (
            &[0x0100_0029, 0],
            DirtyLane {
                lane: 'C',
                wide: false,
            },
        ),
        (
            &[0x0100_0100, 0x2a, 0],
            DirtyLane {
                lane: 'C',
                wide: true,
            },
        ),
    ];
    for &(raw, expected) in cases {
        let words: Vec<_> = raw.iter().copied().map(CompactOp).collect();
        assert_eq!(decode_at(&words, 0), Err(expected), "{raw:x?}");
    }
}

#[test]
fn reserved_flags_and_unit_destinations_are_rejected() {
    let cases: &[(&[u32], DecodeError)] = &[
        (
            &[0x03, 0x0100_0000],
            DecodeError::ReservedExtensionBits {
                opcode: Opcode::LoadConstWide,
            },
        ),
        (
            &[0x2b, 0x0001_0000],
            DecodeError::ReservedExtensionBits {
                opcode: Opcode::HostSetFieldRef,
            },
        ),
        (
            &[0x18, 0x0300_0000],
            DecodeError::InvalidFlags {
                opcode: Opcode::CallDirect,
                flags: 3,
            },
        ),
        (
            &[0x0100_0018, 0],
            DecodeError::DirtyLane {
                lane: 'C',
                wide: false,
            },
        ),
        (
            &[0x0100_0000, 0x18, 0],
            DecodeError::DirtyLane {
                lane: 'C',
                wide: true,
            },
        ),
        (
            &[0x0200_001f, 0],
            DecodeError::InvalidFlags {
                opcode: Opcode::JumpIfLtI32Imm,
                flags: 2,
            },
        ),
        (
            &[0x8000_0027],
            DecodeError::InvalidFlags {
                opcode: Opcode::Await,
                flags: 0x80,
            },
        ),
        (
            &[0x01_0000, 0x27],
            DecodeError::DirtyLane {
                lane: 'B',
                wide: true,
            },
        ),
    ];
    for &(raw, expected) in cases {
        let words: Vec<_> = raw.iter().copied().map(CompactOp).collect();
        assert_eq!(decode_at(&words, 0), Err(expected), "{raw:x?}");
    }
}

#[test]
fn make_future_rejects_non_ref_flags() {
    for (extension, flags) in [(0x0034_5678, 0), (0x0134_5678, 1), (0x8234_5678, 0x82)] {
        let words = [CompactOp(0x0002_012c), CompactOp(extension)];
        assert_eq!(
            decode_at(&words, 0),
            Err(DecodeError::InvalidFlags {
                opcode: Opcode::MakeFuture,
                flags,
            })
        );
    }
}

#[test]
fn emission_limits_are_explicit() {
    let cases = [
        (
            Opcode::ReturnRef,
            Operands::A { a: 65536 },
            "compact register index",
            0,
            65535,
        ),
        (
            Opcode::Switch,
            Operands::Index {
                reg: 0,
                index: 65536,
            },
            "compact switch table index",
            0,
            65535,
        ),
        (
            Opcode::LoadConst,
            Operands::Index {
                reg: 0,
                index: 0x100_0000,
            },
            "compact constant index",
            0,
            0xff_ffff,
        ),
        (
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 0,
                scalar_base: 0,
                result: ResultSlot::Unit,
                target: 0x100_0000,
            },
            "compact direct call target",
            0,
            0xff_ffff,
        ),
        (
            Opcode::MakeFuture,
            Operands::MakeFuture {
                ref_base: 0,
                scalar_base: 0,
                dst: 0,
                target: 0x100_0000,
            },
            "compact future resume target",
            0,
            0xff_ffff,
        ),
        (
            Opcode::HostGetFieldRef,
            Operands::Field {
                receiver: 65536,
                value: 0,
                field: 0,
            },
            "compact register index",
            0,
            65535,
        ),
        (
            Opcode::HostSetFieldScalar,
            Operands::Field {
                receiver: 0,
                value: 65536,
                field: 0,
            },
            "compact register index",
            0,
            65535,
        ),
        (
            Opcode::HostGetFieldScalar,
            Operands::Field {
                receiver: 0,
                value: 0,
                field: 65536,
            },
            "compact host field table index",
            0,
            65535,
        ),
        (
            Opcode::LoadImmI,
            Operands::Imm { dst: 0, imm: 32768 },
            "compact integer immediate",
            -32768,
            32767,
        ),
        (
            Opcode::AddI64Imm,
            Operands::AluImm {
                dst: 0,
                lhs: 0,
                imm: -129,
            },
            "compact arithmetic immediate",
            -128,
            127,
        ),
        (
            Opcode::Jump,
            Operands::Jump {
                offset: i64::from(i32::MAX) + 1,
            },
            "compact branch offset",
            i64::from(i32::MIN),
            i32::MAX as usize,
        ),
        (
            Opcode::JumpBackLong,
            Operands::Jump {
                offset: i64::from(i32::MIN) - 1,
            },
            "compact branch offset",
            i64::from(i32::MIN),
            i32::MAX as usize,
        ),
    ];
    for (opcode, operands, resource, min, limit) in cases {
        assert_eq!(
            encode(opcode, operands),
            Err(EncodeError::CompileLimitExceeded {
                resource,
                min,
                limit
            })
        );
    }
    assert_eq!(
        encode(Opcode::Wide, Operands::None),
        Err(EncodeError::PrefixOnly)
    );
    assert_eq!(
        encode(Opcode::ReturnUnit, Operands::A { a: 0 }),
        Err(EncodeError::OperandMismatch {
            opcode: Opcode::ReturnUnit
        })
    );
    assert_eq!(check_function_word_count(MAX_FUNCTION_WORDS), Ok(()));
    assert_eq!(
        check_function_word_count(MAX_FUNCTION_WORDS + 1),
        Err(EncodeError::CompileLimitExceeded {
            resource: "compact function words",
            min: 0,
            limit: MAX_FUNCTION_WORDS,
        })
    );
}
