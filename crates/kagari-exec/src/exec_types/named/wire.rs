//! Portable named contracts; decoding grants no declaration or executable authority.

use crate::exec_types::{
    ConcreteFunctionIdentity,
    identity::wire_error,
    named::{
        AliasContract, FunctionOrigin, ImplementationContract, NamedContract, NamedDeclaration,
    },
    wire::module::ConcreteFunctionIdentityRecord,
};
use crate::{
    declarations::wire::{
        declarations::ConstDefRecord,
        signature::{FnDeclRecord, GenericBoundRecord, GenericParamRecord},
    },
    type_wire::WireType,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::visibility::Visibility;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct FunctionOriginRecord<P = PortableDefinitionRef> {
    placement: P,
    authored: PortableDefinitionRef,
}

impl FunctionOriginRecord {
    pub fn encode(
        value: &FunctionOrigin,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            placement: encoding.reference(&value.placement).map_err(wire_error)?,
            authored: encoding.reference(&value.authored).map_err(wire_error)?,
        })
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<FunctionOrigin, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(FunctionOrigin {
            placement: decoding.resolve(self.placement).map_err(wire_error)?,
            authored: decoding.resolve(self.authored).map_err(wire_error)?,
        })
    }
}

impl FunctionOriginRecord<ConcreteFunctionIdentityRecord> {
    pub fn encode_local(
        value: &FunctionOrigin<ConcreteFunctionIdentity>,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            placement: ConcreteFunctionIdentityRecord::encode(&value.placement, encoding, cancel)?,
            authored: encoding.reference(&value.authored).map_err(wire_error)?,
        })
    }

    pub fn decode_local(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<FunctionOrigin<ConcreteFunctionIdentity>, DefinitionReferenceError> {
        Ok(FunctionOrigin {
            placement: self.placement.decode(decoding, cancel)?,
            authored: decoding.resolve(self.authored).map_err(wire_error)?,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct NamedDeclarationRecord {
    declaration: PortableDefinitionRef,
    visibility: Visibility,
    ambiguous_local_body: Option<String>,
    contract: ContractRecord,
}

#[derive(Serialize, Deserialize)]
enum ContractRecord {
    Function(FnDeclRecord),
    Constant(ConstDefRecord),
    Alias {
        name: String,
        binders: Binders,
        target: WireType,
    },
    Implementation {
        binders: Binders,
        receiver: WireType,
        trait_type: Option<WireType>,
    },
}

#[derive(Serialize, Deserialize)]
struct Binders {
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    parameters: Vec<GenericParamRecord>,
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    bounds: Vec<GenericBoundRecord>,
}

impl NamedDeclarationRecord {
    /// Encode using the enclosing artifact's explicit definition table.
    pub fn encode(
        value: &NamedDeclaration,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let contract = match &value.contract {
            NamedContract::Function(value) => {
                ContractRecord::Function(FnDeclRecord::encode(value, encoding, cancel)?)
            }
            NamedContract::Constant(value) => {
                ContractRecord::Constant(ConstDefRecord::encode(value, encoding, cancel)?)
            }
            NamedContract::Alias(value) => ContractRecord::Alias {
                name: value.name.clone(),
                binders: Binders {
                    parameters: value
                        .generic_params
                        .iter()
                        .map(|value| GenericParamRecord::encode(value, encoding, cancel))
                        .collect::<Result<_, _>>()?,
                    bounds: value
                        .bounds
                        .iter()
                        .map(|value| GenericBoundRecord::encode(value, encoding, cancel))
                        .collect::<Result<_, _>>()?,
                },
                target: WireType::encode(&value.target, encoding, cancel)?,
            },
            NamedContract::Implementation(value) => ContractRecord::Implementation {
                binders: Binders {
                    parameters: value
                        .generic_params
                        .iter()
                        .map(|value| GenericParamRecord::encode(value, encoding, cancel))
                        .collect::<Result<_, _>>()?,
                    bounds: value
                        .bounds
                        .iter()
                        .map(|value| GenericBoundRecord::encode(value, encoding, cancel))
                        .collect::<Result<_, _>>()?,
                },
                receiver: WireType::encode(&value.receiver, encoding, cancel)?,
                trait_type: value
                    .trait_type
                    .as_ref()
                    .map(|ty| WireType::encode(ty, encoding, cancel))
                    .transpose()?,
            },
        };
        Ok(Self {
            declaration: encoding.reference(&value.declaration).map_err(wire_error)?,
            visibility: value.visibility,
            ambiguous_local_body: value.ambiguous_local_body.clone(),
            contract,
        })
    }

    /// Resolve file references; callers must perform semantic and executable checks.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<NamedDeclaration, DefinitionReferenceError> {
        check_cancel(cancel)?;
        let contract = match self.contract {
            ContractRecord::Function(value) => {
                NamedContract::Function(value.decode(decoding, cancel)?)
            }
            ContractRecord::Constant(value) => {
                NamedContract::Constant(value.decode(decoding, cancel)?)
            }
            ContractRecord::Alias {
                name,
                binders,
                target,
            } => NamedContract::Alias(AliasContract {
                name,
                generic_params: binders
                    .parameters
                    .into_iter()
                    .map(|value| value.decode(decoding, cancel))
                    .collect::<Result<_, _>>()?,
                bounds: binders
                    .bounds
                    .into_iter()
                    .map(|value| value.decode(decoding, cancel))
                    .collect::<Result<_, _>>()?,
                target: target.decode(decoding, cancel)?,
            }),
            ContractRecord::Implementation {
                binders,
                receiver,
                trait_type,
            } => NamedContract::Implementation(ImplementationContract {
                generic_params: binders
                    .parameters
                    .into_iter()
                    .map(|value| value.decode(decoding, cancel))
                    .collect::<Result<_, _>>()?,
                bounds: binders
                    .bounds
                    .into_iter()
                    .map(|value| value.decode(decoding, cancel))
                    .collect::<Result<_, _>>()?,
                receiver: receiver.decode(decoding, cancel)?,
                trait_type: trait_type
                    .map(|ty| ty.decode(decoding, cancel))
                    .transpose()?,
            }),
        };
        Ok(NamedDeclaration {
            declaration: decoding.resolve(self.declaration).map_err(wire_error)?,
            visibility: self.visibility,
            ambiguous_local_body: self.ambiguous_local_body,
            contract,
        })
    }
}
