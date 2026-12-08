mod interfaces;
mod native;
mod ranges;

use super::{
    AggregateMember, CompactOp, DecodeError, EncodeError, MAX_FUNCTION_WORDS, Opcode, Operands,
    ResultSlot, check_function_word_count, decode_at, encode,
    read::{Extension, InstructionWords, Lanes},
};

pub(super) fn golden(requested: Opcode, actual: Opcode, operands: Operands, bytes: &[[u8; 4]]) {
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
    let read = InstructionWords::at(&words, 0).unwrap();
    assert_eq!((read.opcode, read.next_pc), (actual, words.len()));
    match operands {
        Operands::Index { reg, index } => assert_eq!((read.lanes.a(), read.index()), (reg, index)),
        Operands::Jump { offset } => assert_eq!(read.relative_offset(), offset),
        Operands::Branch { condition, offset } => assert_eq!(
            (read.lanes.a(), read.relative_offset()),
            (condition, offset)
        ),
        Operands::CallDirect { result, target, .. }
        | Operands::CallNative {
            result,
            import: target,
            ..
        } => assert_eq!(
            (
                read.extension().direct_result(read.lanes),
                read.extension().function_target()
            ),
            (Some(result), target)
        ),
        Operands::CallClosure { result, .. } => {
            assert_eq!(read.extension().closure_result(), Some(result))
        }
        Operands::CallInterface {
            result, contract, ..
        } => assert_eq!(
            (
                read.extension().interface_result(),
                read.extension().interface_contract()
            ),
            (Some(result), contract)
        ),
        _ => {}
    }
}

#[test]
fn packed_relocations_preserve_unrelated_fields_and_reject_narrow_overflow() {
    let call = Extension(CompactOp(0x0200_0007));
    assert_eq!(
        call.replace_function_target(0xff_ffff),
        Some(CompactOp(0x02ff_ffff))
    );
    assert_eq!(call.replace_function_target(0x100_0000), None);
    let interface = Extension(CompactOp(0x001e_9abc));
    assert_eq!(
        interface.replace_interface_contract(0x3fff),
        Some(CompactOp(0xfffe_9abc))
    );
    assert_eq!(interface.replace_interface_contract(0x4000), None);
    let primary = CompactOp::from_le_bytes([Opcode::LoadStaticScalar as u8, 0x51, 1, 2]);
    assert_eq!(
        Lanes::replace_bx(primary, 0xabcd).to_le_bytes(),
        [0x35, 0x51, 0xcd, 0xab]
    );

    // Framing accepts private linked payloads without making them wire encodings.
    let linked = [CompactOp(0x4e), CompactOp(0x1234_5678)];
    let read = InstructionWords::at(&linked, 0).unwrap();
    assert_eq!((read.next_pc, read.extension().bits()), (2, 0x1234_5678));
    assert_eq!(
        decode_at(&linked, 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::MakeInterface
        })
    );
}

#[test]
fn tuple_words_keep_field_indices_and_reserved_bits_distinct_from_wide_lanes() {
    golden(
        Opcode::MakeTuple,
        Opcode::MakeTuple,
        Operands::MakeTuple {
            ref_base: 256,
            scalar_base: 2,
            dst: 3,
        },
        &[[0, 1, 0, 0], [0x5b, 0, 2, 3], [0, 0, 0, 0]],
    );
    golden(
        Opcode::GetTupleFieldRef,
        Opcode::GetTupleFieldRef,
        Operands::TupleField {
            receiver: 9,
            dst: 257,
            field: 0xabcd,
        },
        &[[0, 0, 1, 0], [0x5d, 9, 1, 0], [0xcd, 0xab, 0, 0]],
    );
    for (opcode, bits) in [
        (Opcode::MakeTuple, 1),
        (Opcode::GetTupleFieldScalar, 0x10000),
    ] {
        assert_eq!(
            decode_at(&[CompactOp(opcode as u32), CompactOp(bits)], 0),
            Err(DecodeError::ReservedExtensionBits { opcode })
        );
    }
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
        Opcode::LtI64,
        Opcode::LtI64,
        Operands::Abc {
            a: 1,
            b: 0x203,
            c: 4,
        },
        &[[0, 0, 2, 0], [0x50, 1, 3, 4]],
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
fn field_write_and_array_repeat_words_keep_sources_explicit() {
    for (opcode, tag) in [
        (Opcode::SetStructFieldScalar, 0x53),
        (Opcode::SetStructFieldRef, 0x54),
    ] {
        golden(
            opcode,
            opcode,
            Operands::StructFieldWrite {
                receiver: 0x101,
                src: 0x202,
                layout: 0xabcd,
                field: 0x8976,
            },
            &[[0, 1, 2, 0], [tag, 1, 2, 0], [0xcd, 0xab, 0x76, 0x89]],
        );
        for (words, wide) in [
            (
                vec![CompactOp::from_le_bytes([tag, 1, 2, 1]), CompactOp(0)],
                false,
            ),
            (
                vec![
                    CompactOp::from_le_bytes([0, 1, 2, 1]),
                    CompactOp(u32::from(tag)),
                    CompactOp(0),
                ],
                true,
            ),
        ] {
            assert_eq!(
                decode_at(&words, 0),
                Err(DecodeError::DirtyLane { lane: 'C', wide })
            );
        }
    }
    for (opcode, tag) in [
        (Opcode::ArrayRepeatScalar, 0x55),
        (Opcode::ArrayRepeatRef, 0x57),
    ] {
        golden(
            opcode,
            opcode,
            Operands::Abc {
                a: 0x101,
                b: 0x202,
                c: 0x303,
            },
            &[[0, 1, 2, 3], [tag, 1, 2, 3]],
        );
    }
}

#[test]
fn string_display_and_concat_keep_exact_registers_and_count() {
    golden(
        Opcode::DisplayString,
        Opcode::DisplayString,
        Operands::Ab { a: 1, b: 0x102 },
        &[[0, 0, 1, 0], [0x51, 1, 2, 0]],
    );
    golden(
        Opcode::StrConcatN,
        Opcode::StrConcatN,
        Operands::StrConcatN {
            dst: 0x101,
            base: 0x202,
            array: 0x303,
            count: 0xff,
        },
        &[[0, 1, 2, 3], [0x52, 1, 2, 3], [0xff, 0, 0, 0]],
    );
    assert_eq!(
        decode_at(&[CompactOp(0x52), CompactOp(0x10000)], 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::StrConcatN
        })
    );
}

#[test]
fn result_origin_words_preserve_explicit_refs_and_reject_reserved_bits() {
    golden(
        Opcode::MakeErrResidual,
        Opcode::MakeErrResidual,
        Operands::ResultOrigin {
            dst: 0x101,
            original: 0x203,
            replacement: 0x305,
            import: 0x9876,
        },
        &[[0, 1, 2, 3], [0x4b, 1, 3, 5], [0x76, 0x98, 0, 0]],
    );
    golden(
        Opcode::ForwardErrOrigin,
        Opcode::ForwardErrOrigin,
        Operands::ResultOrigin {
            dst: 1,
            original: 2,
            replacement: 3,
            import: 4,
        },
        &[[0x4c, 1, 2, 3], [4, 0, 0, 0]],
    );
    golden(
        Opcode::MakeResultErr,
        Opcode::MakeResultErr,
        Operands::Construct {
            ref_base: 1,
            scalar_base: 2,
            dst: 3,
            layout: 0x0304,
            variant: Some(1),
        },
        &[[0x4d, 1, 2, 3], [4, 3, 1, 0]],
    );
    assert_eq!(
        decode_at(&[CompactOp(0x4c), CompactOp(0x10000)], 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::ForwardErrOrigin
        }),
    );
}

#[test]
fn aggregate_words_preserve_explicit_registers_and_members() {
    golden(
        Opcode::MakeEnum,
        Opcode::MakeEnum,
        Operands::Construct {
            ref_base: 0x100,
            scalar_base: 0x201,
            dst: 0x304,
            layout: 0x1234,
            variant: Some(0xabcd),
        },
        &[[0, 1, 2, 3], [0x2e, 0, 1, 4], [0x34, 0x12, 0xcd, 0xab]],
    );
    golden(
        Opcode::GetEnumPayloadRef,
        Opcode::GetEnumPayloadRef,
        Operands::AggregateRead {
            receiver: 0x101,
            dst: 0x203,
            layout: 0x4243,
            member: AggregateMember::Payload {
                variant: 0x1234,
                field: 0xff,
            },
        },
        &[[0, 1, 2, 0], [0x32, 1, 3, 0xff], [0x43, 0x42, 0x34, 0x12]],
    );
    assert_eq!(
        decode_at(&[CompactOp(0x2d), CompactOp(0x10000)], 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::MakeStruct
        }),
    );
    assert_eq!(
        decode_at(&[CompactOp(0x0100_0033), CompactOp(0)], 0),
        Err(DecodeError::DirtyLane {
            lane: 'C',
            wide: false
        }),
    );
    assert_eq!(
        decode_at(&[CompactOp(0x0100_0000), CompactOp(0x31), CompactOp(0)], 0),
        Err(DecodeError::DirtyLane {
            lane: 'C',
            wide: true
        }),
    );
    assert!(matches!(
        encode(
            Opcode::GetEnumPayloadScalar,
            Operands::AggregateRead {
                receiver: 0,
                dst: 0,
                layout: 0,
                member: AggregateMember::Payload {
                    variant: 0,
                    field: 256
                },
            }
        ),
        Err(EncodeError::CompileLimitExceeded {
            resource: "compact enum payload position",
            ..
        }),
    ));
}

#[test]
fn static_access_widens_the_register_not_the_index() {
    golden(
        Opcode::LoadStaticRef,
        Opcode::LoadStaticRef,
        Operands::Index {
            reg: 0x201,
            index: 0xabcd,
        },
        &[[0, 2, 0, 0], [0x36, 1, 0xcd, 0xab]],
    );
    golden(
        Opcode::StoreStaticScalar,
        Opcode::StoreStaticScalar,
        Operands::Index {
            reg: 0x11,
            index: 0x1234,
        },
        &[[0x37, 0x11, 0x34, 0x12]],
    );
    assert_eq!(
        decode_at(&[CompactOp(0x0100_0000), CompactOp(0x38)], 0),
        Err(DecodeError::DirtyLane {
            lane: 'C',
            wide: true
        })
    );
    assert_eq!(
        encode(
            Opcode::LoadStaticScalar,
            Operands::Index {
                reg: 0,
                index: 0x10000
            }
        ),
        Err(EncodeError::CompileLimitExceeded {
            resource: "compact static index",
            min: 0,
            limit: 0xffff
        })
    );
}

#[test]
fn closure_call_words_keep_receiver_arguments_and_result_distinct() {
    golden(
        Opcode::MakeClosure,
        Opcode::MakeClosure,
        Operands::MakeClosure {
            ref_base: 0x101,
            scalar_base: 2,
            dst: 3,
            target: 0x123456,
        },
        &[[0, 1, 0, 0], [0x39, 1, 2, 3], [0x56, 0x34, 0x12, 0]],
    );
    golden(
        Opcode::CallClosure,
        Opcode::CallClosure,
        Operands::CallClosure {
            receiver: 0x104,
            ref_base: 0x205,
            scalar_base: 0x306,
            result: ResultSlot::Ref(0x789a),
        },
        &[[0, 1, 2, 3], [0x3a, 4, 5, 6], [0x9a, 0x78, 2, 0]],
    );
    assert_eq!(
        decode_at(&[CompactOp(0x3a), CompactOp(1)], 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::CallClosure
        })
    );
    assert_eq!(
        decode_at(&[CompactOp(0x39), CompactOp(0x0100_0000)], 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::MakeClosure
        })
    );
}

#[test]
fn array_counts_and_string_indices_are_not_register_lanes() {
    for (opcode, tag) in [
        (Opcode::MakeArrayScalar, 0x43),
        (Opcode::MakeArrayRef, 0x56),
    ] {
        golden(
            opcode,
            opcode,
            Operands::MakeArray {
                dst: 0x103,
                base: 0x204,
                count: 0x1234,
            },
            &[[0, 1, 2, 0], [tag, 3, 4, 0], [0x34, 0x12, 0, 0]],
        );
    }
    golden(
        Opcode::LoadString,
        Opcode::LoadStringWide,
        Operands::Index {
            reg: 0x301,
            index: 0x123456,
        },
        &[[0, 3, 0, 0], [0x46, 1, 0, 0], [0x56, 0x34, 0x12, 0]],
    );
    assert_eq!(
        decode_at(&[CompactOp(0x43), CompactOp(0x10000)], 0),
        Err(DecodeError::ReservedExtensionBits {
            opcode: Opcode::MakeArrayScalar
        })
    );
    assert_eq!(
        encode(
            Opcode::MakeArrayScalar,
            Operands::MakeArray {
                dst: 0,
                base: 0,
                count: 0x10000
            }
        ),
        Err(EncodeError::CompileLimitExceeded {
            resource: "compact array element count",
            min: 0,
            limit: 0xffff
        })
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
        Opcode::RemI32Imm,
        Opcode::RemI32Imm,
        Operands::AluImm {
            dst: 0x1122,
            lhs: 0x44,
            imm: -65521,
        },
        &[
            [0, 0x11, 0, 0],
            [0x69, 0x22, 0x44, 0],
            [0x0f, 0, 0xff, 0xff],
        ],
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
