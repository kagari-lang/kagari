//! Fixed wire signatures and binder records.
use crate::{
    declarations::{
        FnDecl,
        callable::MethodPolicy,
        host::HostCallPolicy,
        wire::leaf::{CallableImplementationRecord, NominalTyRecord},
    },
    decode_limits,
    type_wire::{WireType, binder::BinderOwnerRecord, identity::IdentityTransformError},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding},
    },
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    ty::{GenericBound, GenericParam},
};
use serde::{Deserialize, Serialize};

/// Codec record for the scoped GenericParam declaration; identity fields are file-local references.
#[derive(Serialize, Deserialize)]
pub struct GenericParamRecord {
    owner: BinderOwnerRecord,
    position: usize,
}

impl GenericParamRecord {
    /// Encode using the enclosing artifact's canonical identity table.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn encode(
        value: &GenericParam,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        let owner = BinderOwnerRecord::encode(&value.owner, encoding, cancel)?;
        value
            .owner
            .validate_position(value.position)
            .map_err(IdentityTransformError::from)?;
        Ok(Self {
            owner,
            position: value.position,
        })
    }

    /// Resolve into the matching table's scope, without semantic verification evidence.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<GenericParam, DefinitionReferenceError> {
        let owner = self.owner.decode(decoding, cancel)?;
        owner
            .validate_position(self.position)
            .map_err(IdentityTransformError::from)?;
        Ok(GenericParam {
            owner,
            position: self.position,
        })
    }
}

/// Codec record for the scoped GenericBound declaration; identity fields are file-local references.
#[derive(Serialize, Deserialize)]
pub struct GenericBoundRecord {
    ty: WireType,
    #[serde(deserialize_with = "decode_limits::nested")]
    constraints: Vec<NominalTyRecord>,
}

impl GenericBoundRecord {
    /// Encode using the enclosing artifact's canonical identity table.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn encode(
        value: &GenericBound,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            ty: WireType::encode(&value.ty, encoding, cancel)?,
            constraints: value
                .constraints
                .iter()
                .map(|value| NominalTyRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Resolve into the matching table's scope, without semantic verification evidence.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<GenericBound, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(GenericBound {
            ty: self.ty.decode(decoding, cancel)?,
            constraints: self
                .constraints
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// Codec record for the scoped FnDecl declaration; identity fields are file-local references.
#[derive(Serialize, Deserialize)]
pub struct FnDeclRecord {
    host_policy: Option<HostCallPolicy>,
    method_policy: MethodPolicy,
    name: String,
    implementation: CallableImplementationRecord,
    #[serde(deserialize_with = "decode_limits::nested")]
    generic_params: Vec<GenericParamRecord>,
    #[serde(deserialize_with = "decode_limits::nested")]
    bounds: Vec<GenericBoundRecord>,
    #[serde(deserialize_with = "decode_limits::nested")]
    params: Vec<ParamRecord>,
    return_type: WireType,
}

impl FnDeclRecord {
    /// Encode using the enclosing artifact's canonical identity table.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn encode(
        value: &FnDecl,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            method_policy: value.method_policy,
            host_policy: value.host_policy.clone(),
            name: value.signature.name.clone(),
            implementation: CallableImplementationRecord::encode(
                &value.implementation,
                encoding,
                cancel,
            )?,
            generic_params: value
                .signature
                .generic_params
                .iter()
                .map(|value| GenericParamRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            bounds: value
                .signature
                .bounds
                .iter()
                .map(|value| GenericBoundRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            params: value
                .signature
                .params
                .iter()
                .map(|value| ParamRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            return_type: WireType::encode(&value.signature.return_type, encoding, cancel)?,
        })
    }

    /// Resolve into the matching table's scope, without semantic verification evidence.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<FnDecl, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(FnDecl {
            host_policy: self.host_policy,
            method_policy: self.method_policy,
            implementation: self.implementation.decode(decoding, cancel)?,
            signature: FnSignatureCore {
                name: self.name,
                generic_params: self
                    .generic_params
                    .into_iter()
                    .map(|value| value.decode(decoding, cancel))
                    .collect::<Result<_, _>>()?,
                bounds: self
                    .bounds
                    .into_iter()
                    .map(|value| value.decode(decoding, cancel))
                    .collect::<Result<_, _>>()?,
                params: self
                    .params
                    .into_iter()
                    .map(|value| value.decode(decoding, cancel))
                    .collect::<Result<_, _>>()?,
                return_type: self.return_type.decode(decoding, cancel)?,
            },
        })
    }
}

/// Codec record for the scoped Param declaration; identity fields are file-local references.
#[derive(Serialize, Deserialize)]
pub(super) struct ParamRecord {
    name: String,
    ty: WireType,
    mutable: bool,
}

impl ParamRecord {
    /// Encode using the enclosing artifact's canonical identity table.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn encode(
        value: &Param,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            name: value.name.clone(),
            ty: WireType::encode(&value.ty, encoding, cancel)?,
            mutable: value.mutable,
        })
    }

    /// Resolve into the matching table's scope, without semantic verification evidence.
    /// Returns reference, cancellation or bounded type-shape errors.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<Param, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Param {
            name: self.name,
            ty: self.ty.decode(decoding, cancel)?,
            mutable: self.mutable,
        })
    }
}
