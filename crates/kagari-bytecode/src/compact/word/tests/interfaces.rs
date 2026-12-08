use super::{CompactOp, DecodeError, Opcode, Operands, ResultSlot, decode_at, golden};

#[test]
fn interface_words_keep_the_receiver_and_contract_explicit() {
    golden(
        Opcode::MakeInterface,
        Opcode::MakeInterface,
        Operands::MakeInterface {
            dst: 0x101,
            receiver: 0x202,
            table: 0x9876,
        },
        &[[0, 1, 2, 0], [0x4e, 1, 2, 0], [0x76, 0x98, 0, 0]],
    );
    golden(
        Opcode::UpcastInterface,
        Opcode::UpcastInterface,
        Operands::Ab { a: 0x101, b: 0x202 },
        &[[0, 1, 2, 0], [0x61, 1, 2, 0]],
    );
    golden(
        Opcode::CallInterface,
        Opcode::CallInterface,
        Operands::CallInterface {
            receiver: 0x101,
            ref_base: 0x202,
            scalar_base: 0x303,
            result: ResultSlot::Ref(0xabcd),
            contract: 0x3fff,
        },
        &[[0, 1, 2, 3], [0x4f, 1, 2, 3], [0xcd, 0xab, 0xfe, 0xff]],
    );
    for (opcode, extension) in [
        (Opcode::MakeInterface, 0x10000),
        (Opcode::CallInterface, 0x40001),
    ] {
        assert_eq!(
            decode_at(&[CompactOp(opcode as u32), CompactOp(extension)], 0),
            Err(DecodeError::ReservedExtensionBits { opcode })
        );
    }
}
