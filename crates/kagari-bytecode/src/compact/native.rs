//! Independent descriptor admission for the straight-line Compact scalar ABI.
pub mod bundle;
pub mod scalar;

use crate::compact::{
    program::{PcOrigin, SlotType},
    verify::VerifiedCompactProgram,
    word::Opcode,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        compact_native_call::overflow_word_pc,
        native::ExecutableTrap,
        native_call::{JIT_POLL_EXECUTION_SYMBOL, JIT_STATUS_INTEGER_OVERFLOW},
    },
    ids::FunctionRef,
    native::{ExecutableDebugInfo, ExecutableFunctionArtifact, ExecutableSafepointKind},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use thiserror::Error;

#[derive(Debug, PartialEq, Eq, Error)]
pub enum MetadataError {
    #[error("native metadata names {actual:?}, expected {expected:?}")]
    WrongFunction {
        expected: FunctionRef,
        actual: FunctionRef,
    },
    #[error("unknown Compact function {0:?}")]
    UnknownFunction(FunctionRef),
    #[error("Compact body does not have the supported scalar native ABI")]
    UnsupportedAbi,
    #[error("unsupported Compact native opcode {opcode} at word PC {pc}")]
    UnsupportedInstruction { opcode: Opcode, pc: usize },
    #[error("missing verified Compact origin at word PC {0}")]
    MissingOrigin(usize),
    #[error("{kind} word PC mismatch (expected {expected:?}, found {actual:?})")]
    PointPc {
        kind: &'static str,
        expected: Option<usize>,
        actual: Option<usize>,
    },
    #[error("invalid poll helper or stack map at word PC {0}")]
    InvalidSafepoint(usize),
    #[error("invalid checked-overflow trap at word PC {0}")]
    InvalidTrap(usize),
    #[error("unexpected Compact native debug metadata")]
    DebugMetadata,
    #[error("Compact native metadata validation cancelled")]
    Cancelled,
}

/// Admitted metadata borrowed from one exact verified body and immutable descriptor.
#[derive(Debug)]
pub struct VerifiedNativeMetadata<'a> {
    traps: &'a [ExecutableTrap],
    origins: &'a [PcOrigin],
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum OverflowStatusError {
    #[error("Compact overflow status has no word PC")]
    MissingWordPc,
    #[error("word PC {0} is not an admitted Compact overflow site")]
    UnknownTrap(usize),
}

impl<'a> VerifiedNativeMetadata<'a> {
    /// Resolve an overflow status at an admitted trap site in this body. Other
    /// nonnegative statuses are returned as `None` for the ordinary status handler.
    /// Reject the legacy overflow status and encoded PCs absent from this table.
    pub fn overflow_origin(
        &self,
        status: i32,
    ) -> Result<Option<&'a PcOrigin>, OverflowStatusError> {
        if status == JIT_STATUS_INTEGER_OVERFLOW {
            return Err(OverflowStatusError::MissingWordPc);
        }
        let Some(pc) = overflow_word_pc(status) else {
            return Ok(None);
        };
        self.traps
            .binary_search_by_key(&pc, |trap| trap.instruction_offset)
            .map_err(|_| OverflowStatusError::UnknownTrap(pc))?;
        let origin = self
            .origins
            .binary_search_by_key(&pc, |origin| origin.pc as usize)
            .expect("admission requires an origin for every trap");
        Ok(Some(&self.origins[origin]))
    }
}

/// Check symbolic or finalized metadata against the installer's selected body.
/// Offsets are exact logical word starts, not instruction ordinals, origin IDs
/// or machine-code offsets. The caller establishes exact executable-generation
/// and native-image correspondence separately; matching points cannot prove it.
pub fn validate<'a>(
    program: &'a VerifiedCompactProgram,
    id: FunctionRef,
    artifact: &'a ExecutableFunctionArtifact,
    cancel: &CancellationToken,
) -> Result<VerifiedNativeMetadata<'a>, MetadataError> {
    cancel.check().map_err(|_| MetadataError::Cancelled)?;
    if artifact.function != id {
        return Err(MetadataError::WrongFunction {
            expected: id,
            actual: artifact.function,
        });
    }
    let function = program
        .function(id)
        .ok_or(MetadataError::UnknownFunction(id))?;
    let code = program.instructions(id).expect("sealed Compact body");
    if function.is_async
        || program.closure_entry(id).is_some()
        || !function.signature.params.is_empty()
        || !scalar(&function.signature.result)
        || !function.refs.is_empty()
        || function.max_out_refs != 0
        || function.max_out_scalars != 0
        || !function
            .scalars
            .iter()
            .all(|slot| matches!(slot, SlotType::Value(ty) if scalar(ty)))
    {
        return Err(MetadataError::UnsupportedAbi);
    }
    if artifact.debug != ExecutableDebugInfo::default() {
        return Err(MetadataError::DebugMetadata);
    }
    let mut origins = function.debug.origins.iter();
    let mut safepoints = artifact.safepoints.iter();
    let mut traps = artifact.code.traps.iter();
    for (index, instruction) in code.iter().enumerate() {
        cancel.check().map_err(|_| MetadataError::Cancelled)?;
        let pc = instruction.start_pc;
        let last = index + 1 == code.len();
        let checked = match instruction.opcode {
            Opcode::ReturnScalar | Opcode::ReturnUnit if last => false,
            Opcode::Poll if !last => false,
            Opcode::AddI32
            | Opcode::SubI32
            | Opcode::MulI32
            | Opcode::AddI32Imm
            | Opcode::SubI32Imm
            | Opcode::MulI32Imm
                if !last =>
            {
                true
            }
            Opcode::LoadImmI
            | Opcode::LoadConst
            | Opcode::LoadConstWide
            | Opcode::MoveScalar
            | Opcode::EqI32
            | Opcode::LtI32
                if !last =>
            {
                continue;
            }
            opcode => return Err(MetadataError::UnsupportedInstruction { opcode, pc }),
        };
        if !origins
            .by_ref()
            .find(|origin| origin.pc as usize >= pc)
            .is_some_and(|origin| origin.pc as usize == pc)
        {
            return Err(MetadataError::MissingOrigin(pc));
        }
        let point = safepoints.next();
        require_pc(
            "safepoint",
            Some(pc),
            point.map(|point| point.instruction_offset),
        )?;
        let point = point.expect("matching safepoint");
        if !matches!(&point.kind, ExecutableSafepointKind::RuntimeHelperCall { helper }
            if helper == JIT_POLL_EXECUTION_SYMBOL)
            || !point.stack_map.live_slots.is_empty()
        {
            return Err(MetadataError::InvalidSafepoint(pc));
        }
        if checked {
            let trap = traps.next();
            require_pc(
                "overflow trap",
                Some(pc),
                trap.map(|trap| trap.instruction_offset),
            )?;
            if trap.expect("matching trap").reason != "integer overflow" {
                return Err(MetadataError::InvalidTrap(pc));
            }
        }
    }
    require_pc(
        "safepoint",
        None,
        safepoints.next().map(|point| point.instruction_offset),
    )?;
    require_pc(
        "overflow trap",
        None,
        traps.next().map(|trap| trap.instruction_offset),
    )?;
    Ok(VerifiedNativeMetadata {
        traps: &artifact.code.traps,
        origins: &function.debug.origins,
    })
}

fn scalar(ty: &Ty) -> bool {
    matches!(
        ty.kind(),
        TyKind::Builtin(BuiltinType::Unit | BuiltinType::Bool | BuiltinType::I32)
    )
}

fn require_pc(
    kind: &'static str,
    expected: Option<usize>,
    actual: Option<usize>,
) -> Result<(), MetadataError> {
    if expected != actual {
        return Err(MetadataError::PointPc {
            kind,
            expected,
            actual,
        });
    }
    Ok(())
}
