//! Operand records for the canonical MIR evidence format.
use crate::{
    ids::InstanceId,
    instruction::{AggregateFieldRef, CallTarget, MirValue, RuntimeHelper},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::DefinitionEncoding,
    },
};
use kagari_exec::{
    abi::representation::ValueType, builtin_bridges::RuntimePrimitive,
    declarations::wire::leaf::NominalTyRecord, decode_limits::ReservedZero,
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct AggregateFieldRefRecord {
    owner: NominalTyRecord,
    slot: usize,
    // The retired access option occupied this byte in the evidence format.
    reserved: ReservedZero,
}

impl AggregateFieldRefRecord {
    pub(super) fn encode(
        value: &AggregateFieldRef,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            owner: NominalTyRecord::encode(&value.owner, encoding, cancel)?,
            slot: value.slot,
            reserved: ReservedZero::default(),
        })
    }
}

#[derive(Serialize)]
pub(super) enum CallTargetRecord {
    #[serde(skip_serializing)]
    #[allow(dead_code, reason = "reserves a normalized-away evidence tag")]
    SourceFunction,
    Function(InstanceId),
    #[serde(skip_serializing)]
    #[allow(dead_code, reason = "reserves a normalized-away evidence tag")]
    InterfaceMethod,
    #[serde(skip_serializing)]
    #[allow(dead_code, reason = "reserves a normalized-away evidence tag")]
    Native,
    Value(MirValue),
    Closure {
        value: MirValue,
        params: Vec<ValueType>,
        return_type: ValueType,
    },
    RuntimePrimitive(RuntimePrimitive),
    RuntimeHelper(u32),
}

impl CallTargetRecord {
    pub(super) fn encode(
        value: &CallTarget,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match value {
            CallTarget::Function(id) => Self::Function(*id),
            CallTarget::Value(value) => Self::Value(*value),
            CallTarget::Closure {
                value,
                params,
                return_type,
            } => Self::Closure {
                value: *value,
                params: params.clone(),
                return_type: *return_type,
            },
            CallTarget::RuntimePrimitive(primitive) => Self::RuntimePrimitive(*primitive),
            // The helper tag follows four retired tags in the evidence bytes.
            CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall) => Self::RuntimeHelper(4),
            CallTarget::SourceFunction(_)
            | CallTarget::InterfaceMethod(_)
            | CallTarget::Native(_) => {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        })
    }
}
