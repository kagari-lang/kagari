//! File-local MIR call targets, aggregate fields and Host paths.
use crate::codec::wire::wire_error;
use crate::{
    ids::InstanceId,
    instruction::{
        AggregateFieldRef, CallTarget, MirValue, PathRef, RuntimeHelper, SourceFunctionContract,
    },
};
use kagari_abi::representation::ValueType;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_contract::{
    callable::wire::{InterfaceCallContractRecord, SharedCallRecord},
    native_import::wire::NativeImportRecord,
    standard::RuntimePrimitive,
};
use kagari_types::{
    declaration::wire::{leaf::NominalTyRecord, path::PathDeclarationRecord},
    decode_limits::ReservedZero,
    ty::wire::WireType,
};
use serde::{Deserialize, Serialize};

/// File-local AggregateFieldRef facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(crate) struct AggregateFieldRefRecord {
    owner: NominalTyRecord,
    slot: usize,
    // The retired reference access option occupied this byte. Only zero is valid.
    reserved: ReservedZero,
}

impl AggregateFieldRefRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn encode(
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

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<AggregateFieldRef, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(AggregateFieldRef {
            owner: self.owner.decode(decoding, cancel)?,
            slot: self.slot,
        })
    }
}

/// File-local PathRef facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(crate) struct PathRefRecord {
    declaration: Option<PathDeclarationRecord>,
    contract_fingerprint: u64,
    root_ty: ValueType,
    result_ty: ValueType,
    read_only: bool,
    debug_name: String,
}

impl PathRefRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn encode(
        value: &PathRef,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            declaration: value
                .declaration
                .as_ref()
                .map(|value| PathDeclarationRecord::encode(value, encoding, cancel))
                .transpose()?,
            contract_fingerprint: value.contract_fingerprint,
            root_ty: value.root_ty,
            result_ty: value.result_ty,
            read_only: value.read_only,
            debug_name: value.debug_name.clone(),
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<PathRef, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(PathRef {
            declaration: self
                .declaration
                .map(|value| value.decode(decoding, cancel))
                .transpose()?,
            contract_fingerprint: self.contract_fingerprint,
            root_ty: self.root_ty,
            result_ty: self.result_ty,
            read_only: self.read_only,
            debug_name: self.debug_name,
        })
    }
}

/// File-local CallTarget facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(crate) enum CallTargetRecord {
    Shared(Box<SharedCallRecord>),
    SourceFunction(Box<SourceFunctionContractRecord>),
    Function(InstanceId),
    InterfaceMethod(Box<InterfaceCallContractRecord>),
    Native(Box<NativeImportRecord>),
    Value(MirValue),
    Closure {
        value: MirValue,
        #[serde(deserialize_with = "kagari_contract::decode_limits::nested")]
        params: Vec<ValueType>,
        return_type: ValueType,
    },
    RuntimePrimitive(RuntimePrimitive),
    RuntimeHelper(RuntimeHelperRecord),
}

#[derive(Serialize, Deserialize)]
pub(crate) enum RuntimeHelperRecord {
    // Keep the retired tags in Serde's positional decoder; conversion rejects them.
    #[serde(skip_serializing)]
    RetiredTypeOf,
    #[serde(skip_serializing)]
    RetiredGetField,
    #[serde(skip_serializing)]
    RetiredSetField,
    #[serde(skip_serializing)]
    RetiredSetIndex,
    DynamicCall,
}

impl CallTargetRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn encode(
        value: &CallTarget,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match value {
            CallTarget::Shared(field0) => Self::Shared(Box::new(SharedCallRecord::encode(
                field0.as_ref(),
                encoding,
                cancel,
            )?)),
            CallTarget::SourceFunction(field0) => Self::SourceFunction(Box::new(
                SourceFunctionContractRecord::encode(field0.as_ref(), encoding, cancel)?,
            )),
            CallTarget::Function(field0) => Self::Function(*field0),
            CallTarget::InterfaceMethod(field0) => Self::InterfaceMethod(Box::new(
                InterfaceCallContractRecord::encode(field0.as_ref(), encoding, cancel)?,
            )),
            CallTarget::Native(field0) => Self::Native(Box::new(NativeImportRecord::encode(
                field0.as_ref(),
                encoding,
                cancel,
            )?)),
            CallTarget::Value(field0) => Self::Value(*field0),
            CallTarget::Closure {
                value,
                params,
                return_type,
            } => Self::Closure {
                value: *value,
                params: params.clone(),
                return_type: *return_type,
            },
            CallTarget::RuntimePrimitive(field0) => Self::RuntimePrimitive(*field0),
            CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall) => {
                Self::RuntimeHelper(RuntimeHelperRecord::DynamicCall)
            }
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<CallTarget, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match self {
            Self::Shared(field0) => {
                CallTarget::Shared(Box::new((*field0).decode(decoding, cancel)?))
            }
            Self::SourceFunction(field0) => {
                CallTarget::SourceFunction(Box::new((*field0).decode(decoding, cancel)?))
            }
            Self::Function(field0) => CallTarget::Function(field0),
            Self::InterfaceMethod(field0) => {
                CallTarget::InterfaceMethod(Box::new((*field0).decode(decoding, cancel)?))
            }
            Self::Native(field0) => {
                CallTarget::Native(Box::new((*field0).decode(decoding, cancel)?))
            }
            Self::Value(field0) => CallTarget::Value(field0),
            Self::Closure {
                value,
                params,
                return_type,
            } => CallTarget::Closure {
                value,
                params,
                return_type,
            },
            Self::RuntimePrimitive(field0) => CallTarget::RuntimePrimitive(field0),
            Self::RuntimeHelper(RuntimeHelperRecord::DynamicCall) => {
                CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall)
            }
            Self::RuntimeHelper(_) => return Err(DefinitionReferenceError::InvalidContract),
        })
    }
}

/// File-local SourceFunctionContract facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub(crate) struct SourceFunctionContractRecord {
    declaration: PortableDefinitionRef,
    #[serde(deserialize_with = "kagari_contract::decode_limits::nested")]
    arguments: Vec<WireType>,
    #[serde(deserialize_with = "kagari_contract::decode_limits::nested")]
    params: Vec<ValueType>,
    return_type: ValueType,
}

impl SourceFunctionContractRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn encode(
        value: &SourceFunctionContract,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            declaration: encoding.reference(&value.declaration).map_err(wire_error)?,
            arguments: value
                .arguments
                .iter()
                .map(|value| {
                    Ok::<_, DefinitionReferenceError>(WireType::encode(value, encoding, cancel)?)
                })
                .collect::<Result<_, _>>()?,
            params: value.params.clone(),
            return_type: value.return_type,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub(crate) fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<SourceFunctionContract, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(SourceFunctionContract {
            declaration: decoding.resolve(self.declaration).map_err(wire_error)?,
            arguments: self
                .arguments
                .into_iter()
                .map(|value| Ok::<_, DefinitionReferenceError>(value.decode(decoding, cancel)?))
                .collect::<Result<_, _>>()?,
            params: self.params,
            return_type: self.return_type,
        })
    }
}
