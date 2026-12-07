use super::{
    CompactOp, DecodeError, EncodeError, MAX_FUNCTION_WORDS, Opcode, Operands, ResultSlot,
    check_function_word_count, decode_at, encode,
};

fn golden(requested: Opcode, actual: Opcode, operands: Operands, bytes: &[[u8; 4]]) {
    let words: Vec<_> = bytes
        .iter()
        .copied()
        .map(CompactOp::from_le_bytes)
        .collect();
    let encoded = encode(requested, operands).unwrap();
    assert_eq!(encoded.as_words(), words, "{requested}");
    assert!(
        encoded
            .as_words()
            .iter()
            .map(|word| word.to_le_bytes())
            .eq(bytes.iter().copied())
    );
    let decoded = decode_at(&words, 0).unwrap();
    assert_eq!(decoded.opcode, actual);
    assert_eq!(decoded.operands, operands);
    assert_eq!(decoded.next_pc, words.len());
}

#[test]
fn word_lanes_and_little_endian_bytes() {
    assert_eq!(size_of::<CompactOp>(), 4);
    assert_eq!(
        CompactOp(0x0123_4567).to_le_bytes(),
        [0x67, 0x45, 0x23, 0x01]
    );
    assert_eq!(
        CompactOp::from_le_bytes([0x67, 0x45, 0x23, 0x01]).0,
        0x0123_4567
    );
    golden(
        Opcode::AddI32,
        Opcode::AddI32,
        Operands::Abc { a: 1, b: 2, c: 255 },
        &[[0x08, 1, 2, 255]],
    );
    golden(
        Opcode::AddI32,
        Opcode::AddI32,
        Operands::Abc {
            a: 256,
            b: 0x20a,
            c: 65535,
        },
        &[[0, 1, 2, 255], [0x08, 0, 10, 255]],
    );
    golden(
        Opcode::MoveToOutRef,
        Opcode::MoveToOutRef,
        Operands::Ab { a: 0x0401, b: 255 },
        &[[0, 4, 0, 0], [0x06, 1, 255, 0]],
    );
    golden(
        Opcode::LoadImmI,
        Opcode::LoadImmI,
        Operands::Imm {
            dst: 3,
            imm: -32768,
        },
        &[[1, 3, 0, 0x80]],
    );
    golden(
        Opcode::LoadImmI,
        Opcode::LoadImmI,
        Operands::Imm {
            dst: 0x0201,
            imm: 32767,
        },
        &[[0, 2, 0, 0], [1, 1, 0xff, 0x7f]],
    );
    golden(
        Opcode::LoadConst,
        Opcode::LoadConst,
        Operands::Index {
            reg: 255,
            index: 65535,
        },
        &[[2, 255, 255, 255]],
    );
    golden(
        Opcode::LoadConst,
        Opcode::LoadConstWide,
        Operands::Index {
            reg: 256,
            index: 65536,
        },
        &[[0, 1, 0, 0], [3, 0, 0, 0], [0, 0, 1, 0]],
    );
    golden(
        Opcode::LoadConstWide,
        Opcode::LoadConstWide,
        Operands::Index {
            reg: 0,
            index: 0xff_ffff,
        },
        &[[3, 0, 0, 0], [255, 255, 255, 0]],
    );
    golden(
        Opcode::Switch,
        Opcode::Switch,
        Operands::Index {
            reg: 11,
            index: 0x3412,
        },
        &[[0x17, 11, 0x12, 0x34]],
    );
}

#[test]
fn call_flags_and_result_lanes() {
    golden(
        Opcode::CallDirect,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 4,
            scalar_base: 5,
            result: ResultSlot::Unit,
            target: 0,
        },
        &[[0x18, 4, 5, 0], [0, 0, 0, 0]],
    );
    golden(
        Opcode::CallDirect,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 1,
            scalar_base: 2,
            result: ResultSlot::Scalar(3),
            target: 0x03_0201,
        },
        &[[0x18, 1, 2, 3], [1, 2, 3, 1]],
    );
    golden(
        Opcode::CallDirect,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0x0104,
            scalar_base: 0x0205,
            result: ResultSlot::Ref(0xff06),
            target: 0xff_ffff,
        },
        &[[0, 1, 2, 255], [0x18, 4, 5, 6], [255, 255, 255, 2]],
    );
    golden(
        Opcode::Await,
        Opcode::Await,
        Operands::Await {
            future: 257,
            result: ResultSlot::Ref(514),
        },
        &[[0, 1, 2, 0], [0x27, 1, 2, 2]],
    );
}

#[test]
fn make_future_encodes_ref_result_and_widens_only_registers() {
    let opcode = Opcode::MakeFuture;
    let operands = Operands::MakeFuture {
        ref_base: 1,
        scalar_base: 2,
        dst: 3,
        target: 0xff_ffff,
    };
    let words = [CompactOp(0x0302_012c), CompactOp(0x02ff_ffff)];
    assert_eq!(encode(opcode, operands).unwrap().as_words(), &words);
    let decoded = decode_at(&words, 0).unwrap();
    assert_eq!(decoded.opcode, opcode);
    assert_eq!(decoded.operands, operands);
    assert_eq!(decoded.next_pc, 2);
    assert_eq!(
        decoded.to_string(),
        "0000: MakeFuture refs=1, scalars=2, dst=ref[3], target=16777215"
    );

    golden(
        opcode,
        opcode,
        Operands::MakeFuture {
            ref_base: 0x0104,
            scalar_base: 0x0205,
            dst: 0xff06,
            target: 0x03_0201,
        },
        &[[0, 1, 2, 255], [0x2c, 4, 5, 6], [1, 2, 3, 2]],
    );
}

#[test]
fn host_field_formats_widen_only_registers() {
    golden(
        Opcode::HostGetFieldScalar,
        Opcode::HostGetFieldScalar,
        Operands::Field {
            receiver: 1,
            value: 255,
            field: 0x3412,
        },
        &[[0x28, 1, 255, 0], [0x12, 0x34, 0, 0]],
    );
    golden(
        Opcode::HostGetFieldRef,
        Opcode::HostGetFieldRef,
        Operands::Field {
            receiver: 0x0102,
            value: 3,
            field: 0,
        },
        &[[0, 1, 0, 0], [0x29, 2, 3, 0], [0, 0, 0, 0]],
    );
    golden(
        Opcode::HostSetFieldScalar,
        Opcode::HostSetFieldScalar,
        Operands::Field {
            receiver: 4,
            value: 0x0205,
            field: 6,
        },
        &[[0, 0, 2, 0], [0x2a, 4, 5, 0], [6, 0, 0, 0]],
    );
    golden(
        Opcode::HostSetFieldRef,
        Opcode::HostSetFieldRef,
        Operands::Field {
            receiver: 65535,
            value: 0x0307,
            field: 65535,
        },
        &[[0, 255, 3, 0], [0x2b, 255, 7, 0], [255, 255, 0, 0]],
    );
}

#[test]
fn pending_fusion_formats_keep_immediates_and_flags_out_of_wide() {
    golden(
        Opcode::MulI32Imm,
        Opcode::MulI32Imm,
        Operands::AluImm {
            dst: 0x0102,
            lhs: 0x0304,
            imm: -128,
        },
        &[[0, 1, 3, 0], [0x24, 2, 4, 0x80]],
    );
    golden(
        Opcode::JumpIfLtI32,
        Opcode::JumpIfLtI32,
        Operands::CompareBranch {
            lhs: 0x3412,
            rhs: 0x5678,
            invert: true,
            offset: -32,
        },
        &[
            [0, 0x34, 0x56, 0],
            [0x1e, 0x12, 0x78, 1],
            [0xe0, 0xff, 0xff, 0xff],
        ],
    );
    golden(
        Opcode::JumpIfLtI32Imm,
        Opcode::JumpIfLtI32Imm,
        Operands::CompareBranchImm {
            lhs: 256,
            imm: -1,
            invert: false,
            offset: 0x0403_0201,
        },
        &[[0, 1, 0, 0], [0x1f, 0, 0xff, 0], [1, 2, 3, 4]],
    );
    for (opcode, tag, step, byte) in [
        (Opcode::ForLoopI32, 0x20, -128, 0x80),
        (Opcode::ForLoopI64, 0x21, 127, 0x7f),
    ] {
        golden(
            opcode,
            opcode,
            Operands::ForLoop {
                index: 2,
                limit: 256,
                step,
                offset: -256,
            },
            &[[0, 0, 1, 0], [tag, 2, 0, byte], [0, 0xff, 0xff, 0xff]],
        );
    }
}

#[test]
fn branch_widths_promote_without_changing_the_condition_or_offset() {
    for (short, long) in [
        (Opcode::Jump, Opcode::JumpLong),
        (Opcode::JumpBack, Opcode::JumpBackLong),
        (Opcode::JumpIfTrue, Opcode::JumpIfTrueLong),
        (Opcode::JumpIfFalse, Opcode::JumpIfFalseLong),
    ] {
        let conditional = matches!(short, Opcode::JumpIfTrue | Opcode::JumpIfFalse);
        let operands = |offset| {
            if conditional {
                Operands::Branch {
                    condition: 256,
                    offset,
                }
            } else {
                Operands::Jump { offset }
            }
        };
        for (offset, expected, primary_len) in [
            (-32768, short, 1),
            (32767, short, 1),
            (-32769, long, 2),
            (32768, long, 2),
            (i64::from(i32::MIN), long, 2),
            (i64::from(i32::MAX), long, 2),
        ] {
            let encoded = encode(short, operands(offset)).unwrap();
            let decoded = decode_at(encoded.as_words(), 0).unwrap();
            assert_eq!(decoded.opcode, expected);
            assert_eq!(decoded.operands, operands(offset));
            assert_eq!(decoded.next_pc, primary_len + usize::from(conditional));
        }
    }
    golden(
        Opcode::JumpBack,
        Opcode::JumpBack,
        Operands::Jump { offset: -256 },
        &[[0x10, 0, 0, 0xff]],
    );
    golden(
        Opcode::JumpIfFalse,
        Opcode::JumpIfFalseLong,
        Operands::Branch {
            condition: 0x1234,
            offset: -32769,
        },
        &[
            [0, 0x12, 0, 0],
            [0x16, 0x34, 0, 0],
            [0xff, 0x7f, 0xff, 0xff],
        ],
    );
    golden(
        Opcode::JumpLong,
        Opcode::JumpLong,
        Operands::Jump { offset: 1 },
        &[[0x13, 0, 0, 0], [1, 0, 0, 0]],
    );
}

#[test]
fn scan_reports_logical_starts_and_relative_bases() {
    let words = [
        CompactOp(0x1c),        // Poll.
        CompactOp(0x0100),      // Wide A at PC 1.
        CompactOp(0x0015),      // JumpIfTrueLong, A low byte = 0.
        CompactOp(5),           // Offset, not MoveScalar.
        CompactOp(0x0100),      // Wide A at PC 4.
        CompactOp(0x1217),      // Switch, A low byte = 0x12, table index = 0.
        CompactOp(0xfffa_0010), // JumpBack -6.
    ];
    let mut pc = 0;
    for (start, next, base) in [
        (0, 1, None),
        (1, 4, Some(1)),
        (4, 6, Some(4)),
        (6, 7, Some(6)),
    ] {
        let decoded = decode_at(&words, pc).unwrap();
        assert_eq!(decoded.start_pc, start);
        assert_eq!(decoded.next_pc, next);
        assert_eq!(decoded.branch_offset_base(), base);
        pc = decoded.next_pc;
    }
    let branch = decode_at(&words, 1).unwrap();
    assert_eq!(branch.to_string(), "0001: JumpIfTrueLong cond=256, +5");
    assert_eq!(
        decode_at(&words, pc),
        Err(DecodeError::MissingInstruction { pc: 7 })
    );
}

#[test]
fn malformed_primary_and_wide_encodings_are_rejected() {
    use DecodeError::{
        ChainedWide, DirtyLane, MissingExtension, RedundantWide, TrailingWide, UnknownOpcode,
    };

    let cases: &[(&[u32], DecodeError)] = &[
        (&[0xff], UnknownOpcode { tag: 0xff }),
        (&[0x0100, 0x2d], UnknownOpcode { tag: 0x2d }),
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
            &[0x0100, 0x1c],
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
        encode(Opcode::Poll, Operands::A { a: 0 }),
        Err(EncodeError::OperandMismatch {
            opcode: Opcode::Poll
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
