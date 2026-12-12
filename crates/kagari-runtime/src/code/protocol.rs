//! Prove the exact computation of a closed protocol body at image link.

use kagari_bytecode::{
    program::CompactFunction,
    word::{DecodedInstruction, Opcode, Operands, hashing::HashInput},
};
use kagari_exec::exec_types::{GeneratedEntry, bridges::ProtocolHelper};
use kagari_types::{language::Protocol, scalar::BuiltinType, ty::TyKind};

/// Only a verified, self-contained pair of instructions can run without a
/// nested drive. No generated label authorizes skipping arbitrary code.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ScalarProtocol {
    Hash(BuiltinType),
    EqI32,
}

impl ScalarProtocol {
    pub(super) fn link(body: &CompactFunction, ops: &[DecodedInstruction]) -> Option<Self> {
        let GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
            protocol,
            receiver,
            interface: None,
        }) = body.identity.generated.as_deref()?
        else {
            return None;
        };
        let [compute, ret] = ops else {
            return None;
        };
        let Operands::Abc { a, b: 0, c } = compute.operands else {
            return None;
        };
        let TyKind::Builtin(scalar) = receiver.kind() else {
            return None;
        };
        let signature = &body.signature;
        if body.is_async
            || ret.opcode != Opcode::ReturnScalar
            || !matches!(ret.operands, Operands::A { a: src } if src == a)
        {
            return None;
        }
        match (
            protocol,
            signature.params.as_slice(),
            signature.result.kind(),
            compute.opcode,
        ) {
            (Protocol::Hash, [input], TyKind::Builtin(BuiltinType::I64), Opcode::HashValue) => {
                let HashInput::Scalar(ty) = HashInput::decode(c)? else {
                    return None;
                };
                (input == receiver && ty == *scalar).then_some(Self::Hash(ty))
            }
            (Protocol::PartialEq, [a, b], TyKind::Builtin(BuiltinType::Bool), Opcode::EqI32) => {
                (*scalar == BuiltinType::I32 && a == receiver && b == receiver && c == 1)
                    .then_some(Self::EqI32)
            }
            _ => None,
        }
    }
}
