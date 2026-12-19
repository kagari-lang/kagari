use crate::{
    program::TypedConstant,
    word::{DecodedInstruction, Opcode, Operands},
};
use kagari_base::cancellation::Cancelled;
use kagari_exec::ids::FunctionRef;
use thiserror::Error;

/// Failure to project a sealed Compact body into the synchronous native ABI.
#[derive(Debug, Error)]
pub enum ProjectionError {
    #[error("invalid Compact function reference or projection coordinates for {0:?}")]
    Function(FunctionRef),
    #[error("cannot allocate {0} for Compact projection")]
    Allocation(&'static str),
    #[error("Compact native projection cancelled")]
    Cancelled,
}

impl From<Cancelled> for ProjectionError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

pub(super) fn constant(constants: &[TypedConstant], op: DecodedInstruction) -> Option<(u32, u64)> {
    match (op.opcode, op.operands) {
        (Opcode::LoadImmI, Operands::Imm { dst, imm }) => Some((dst, i64::from(imm) as u64)),
        (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, index }) => {
            Some((reg, constants.get(index as usize)?.scalar_bits()?))
        }
        _ => None,
    }
}
