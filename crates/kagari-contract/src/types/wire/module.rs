//! File-local module ABI facts, function identities and interface table applications.
use crate::types::identity::wire_error;
use crate::types::{
    ConcreteFunctionIdentity, InterfaceTableApplication, ModuleContract, TraitContract,
    named::wire::{FunctionOriginRecord, NamedDeclarationRecord},
    wire::PublicItemRecord,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
    },
};
use kagari_types::{
    declaration::wire::{
        declarations::{TraitDefRecord, TypeDeclarationRecord},
        native::NativeDeclarationRecord,
    },
    ty::{Ty, wire::WireType},
};
use serde::{Deserialize, Serialize};

/// File-local ModuleContract facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct ModuleContractRecord {
    #[serde(deserialize_with = "crate::decode_limits::table")]
    native_declarations: Vec<NativeDeclarationRecord>,
    #[serde(deserialize_with = "crate::decode_limits::table")]
    public_items: Vec<PublicItemRecord>,
    #[serde(deserialize_with = "crate::decode_limits::table")]
    private_types: Vec<TypeDeclarationRecord>,
    #[serde(deserialize_with = "crate::decode_limits::table")]
    named_declarations: Vec<NamedDeclarationRecord>,
    #[serde(deserialize_with = "crate::decode_limits::table")]
    function_origins: Vec<FunctionOriginRecord>,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    trait_references: Vec<TraitContractRecord>,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    trait_contracts: Vec<TraitContractRecord>,
}

impl ModuleContractRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &ModuleContract,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            native_declarations: value
                .native_declarations
                .iter()
                .map(|value| NativeDeclarationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            public_items: value
                .public_items
                .iter()
                .map(|value| PublicItemRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            private_types: value
                .private_types
                .iter()
                .map(|value| TypeDeclarationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            named_declarations: value
                .named_declarations
                .iter()
                .map(|value| NamedDeclarationRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            function_origins: value
                .function_origins
                .iter()
                .map(|value| FunctionOriginRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_references: value
                .trait_references
                .iter()
                .map(|value| TraitContractRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_contracts: value
                .trait_contracts
                .iter()
                .map(|value| TraitContractRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ModuleContract, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(ModuleContract {
            native_declarations: self
                .native_declarations
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            public_items: self
                .public_items
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            private_types: self
                .private_types
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            named_declarations: self
                .named_declarations
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            function_origins: self
                .function_origins
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_references: self
                .trait_references
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_contracts: self
                .trait_contracts
                .into_iter()
                .map(|value| value.decode(decoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// File-local TraitContract facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct TraitContractRecord {
    declaration: PortableDefinitionRef,
    abi: TraitDefRecord,
}

impl TraitContractRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &TraitContract,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(Self {
            declaration: encoding.reference(&value.declaration).map_err(wire_error)?,
            abi: TraitDefRecord::encode(&value.abi, encoding, cancel)?,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<TraitContract, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(TraitContract {
            declaration: decoding.resolve(self.declaration).map_err(wire_error)?,
            abi: self.abi.decode(decoding, cancel)?,
        })
    }
}

/// File-local ConcreteFunctionIdentity facts; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct ConcreteFunctionIdentityRecord {
    declaration: PortableDefinitionRef,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    arguments: Vec<WireType>,
}

impl ConcreteFunctionIdentityRecord {
    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn encode(
        value: &ConcreteFunctionIdentity,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        let (declaration, arguments) =
            encode_application(&value.declaration, &value.arguments, encoding, cancel)?;
        Ok(Self {
            declaration,
            arguments,
        })
    }

    /// Convert using the explicit file table; preserve cancellation and shape errors.
    /// The caller verifies declaration membership and semantic contracts separately.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ConcreteFunctionIdentity, DefinitionReferenceError> {
        let (declaration, arguments) =
            decode_application(self.declaration, self.arguments, decoding, cancel)?;
        Ok(ConcreteFunctionIdentity {
            declaration,
            arguments,
        })
    }
}

/// File-local interface table application; no verification evidence is serialized.
#[derive(Serialize, Deserialize)]
pub struct InterfaceTableApplicationRecord {
    declaration: PortableDefinitionRef,
    #[serde(deserialize_with = "crate::decode_limits::nested")]
    arguments: Vec<WireType>,
}

impl InterfaceTableApplicationRecord {
    /// Encode the table declaration and arguments using the file's definition table.
    pub fn encode(
        value: &InterfaceTableApplication,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        let (declaration, arguments) =
            encode_application(&value.declaration, &value.arguments, encoding, cancel)?;
        Ok(Self {
            declaration,
            arguments,
        })
    }

    /// Resolve file-local references. The caller verifies table membership and bounds.
    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<InterfaceTableApplication, DefinitionReferenceError> {
        let (declaration, arguments) =
            decode_application(self.declaration, self.arguments, decoding, cancel)?;
        Ok(InterfaceTableApplication {
            declaration,
            arguments,
        })
    }
}

fn encode_application(
    declaration: &DefinitionId,
    arguments: &[Ty],
    encoding: &DefinitionEncoding,
    cancel: &CancellationToken,
) -> Result<(PortableDefinitionRef, Vec<WireType>), DefinitionReferenceError> {
    check_cancel(cancel)?;
    let declaration = encoding.reference(declaration).map_err(wire_error)?;
    let arguments = arguments
        .iter()
        .map(|value| {
            WireType::encode(value, encoding, cancel).map_err(DefinitionReferenceError::from)
        })
        .collect::<Result<_, _>>()?;
    Ok((declaration, arguments))
}

fn decode_application(
    declaration: PortableDefinitionRef,
    arguments: Vec<WireType>,
    decoding: &DefinitionDecoding,
    cancel: &CancellationToken,
) -> Result<(DefinitionId, Vec<Ty>), DefinitionReferenceError> {
    check_cancel(cancel)?;
    let declaration = decoding.resolve(declaration).map_err(wire_error)?;
    let arguments = arguments
        .into_iter()
        .map(|value| {
            value
                .decode(decoding, cancel)
                .map_err(DefinitionReferenceError::from)
        })
        .collect::<Result<_, _>>()?;
    Ok((declaration, arguments))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bincode::{DefaultOptions, Options};
    use kagari_common::identity::{DefinitionKind, ModuleIdentity, wire::PortableDefinitionTable};
    use kagari_types::{scalar::BuiltinType, ty::GenericParam};

    #[test]
    fn table_application_uses_the_existing_declaration_and_arguments_wire_shape() {
        let root = DefinitionId::root(ModuleIdentity::single_file("table-wire.kgr")).unwrap();
        let declaration = root.child(DefinitionKind::Impl, "MarkerForBox", 0).unwrap();
        let owner = root.child(DefinitionKind::Function, "build", 0).unwrap();
        let argument = GenericParam {
            owner: (&owner).into(),
            position: 0,
        }
        .as_type();
        let application = InterfaceTableApplication {
            declaration: declaration.clone(),
            arguments: vec![argument, Ty::Builtin(BuiltinType::I32)],
        };
        let encoding = PortableDefinitionTable::encode(&[declaration, owner]).unwrap();
        let decoding = encoding.table.decode().unwrap();
        let cancel = CancellationToken::default();
        let codec = DefaultOptions::new().with_fixint_encoding();
        let record =
            InterfaceTableApplicationRecord::encode(&application, &encoding, &cancel).unwrap();
        let bytes = codec.serialize(&record).unwrap();
        let legacy_shape = (
            encoding.reference(&application.declaration).unwrap(),
            application
                .arguments
                .iter()
                .map(|ty| WireType::encode(ty, &encoding, &cancel).unwrap())
                .collect::<Vec<_>>(),
        );
        assert_eq!(bytes, codec.serialize(&legacy_shape).unwrap());
        let decoded: InterfaceTableApplicationRecord = codec.deserialize(&bytes).unwrap();
        assert_eq!(decoded.decode(&decoding, &cancel).unwrap(), application);
    }
}
