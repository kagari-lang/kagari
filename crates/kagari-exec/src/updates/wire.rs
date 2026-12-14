//! File-local identity codecs. Decode with a byte-limited outer artifact codec;
//! these records additionally bound every vector and all conversion work. No
//! completeness, native trust or successful verification flag is serialized.
use crate::native_import::callables::NativeCallableApplication;

pub mod delivery;
pub(super) mod shape;
mod values;
use crate::{
    abi::representation::ValueType,
    call_contracts::{
        construction::evidence::ConstructionWitness, interface::InterfaceCallContract,
    },
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, identity::wire_error},
    ids::FunctionRef,
    native_import::NativeImport,
    source::manifest::SourceManifest,
    updates::{
        BodyClassification, BodyRecord, BodyRequirement, CallRequirement, CanonicalInstruction,
        CanonicalOperand, CurrentTarget, DemandEnvelope, InitializerCode, NativeWitness,
        SourceRecord, SourceToken, StaticInitializer, UnknownReason, UpdateEvidence,
        limits::{Budget, MAX_APPLICATIONS, MAX_NESTED, UpdateError},
    },
};
use kagari_base::identity::{
    ModuleIdentity,
    definition::DefinitionId,
    references::{DefinitionReferenceError, DefinitionReferences},
    wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionTable},
};
use kagari_types::{callable::Signature, ty::Ty};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, io::Write};

/// Use the same bounded definition table for accounting at every admission
/// boundary. A batch shares one table regardless of duplicated call sites.
pub(super) fn accounting_encoding<'a, T: DefinitionReferences + 'a>(
    values: impl IntoIterator<Item = &'a T>,
    budget: &mut Budget<'_>,
) -> Result<DefinitionEncoding, UpdateError> {
    let mut references = HashSet::new();
    let cancel = budget.cancel;
    for value in values {
        value.visit_definition_ids(
            &mut |id| {
                budget.visit().map_err(|error| match error {
                    UpdateError::Cancelled => DefinitionReferenceError::Cancelled,
                    UpdateError::LimitExceeded => DefinitionReferenceError::LimitExceeded,
                    _ => DefinitionReferenceError::InvalidContract,
                })?;
                references.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
    }
    Ok(PortableDefinitionTable::encode(&references).map_err(wire_error)?)
}

/// Charge exactly the wire record shape and size. Membership and equality use
/// checked semantic values, so no serialized byte key is materialized.
pub(super) fn account_call(
    value: &CallRequirement,
    encoding: &DefinitionEncoding,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    value.encode_value(encoding, budget)?;
    Ok(())
}

pub(super) fn account_construction_request(
    value: &InterfaceTableApplication,
    encoding: &DefinitionEncoding,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    // Charge one request record and its discriminator, as for other request kinds.
    budget.records(1)?;
    budget.bytes(4)?;
    value.encode_value(encoding, budget)?;
    Ok(())
}

use values::{Canonical, WireValue};

macro_rules! record {
    ($model:ident => $wire:ident { $($(#[$attr:meta])* $field:ident : $ty:ty $(=> $max:expr)?),* $(,)? }) => {
        #[derive(Serialize, Deserialize)]
        pub struct $wire {
            $($(#[$attr])* $field: <$ty as WireValue>::Record,)*
        }

        impl WireValue for $model {
            type Record = $wire;

            fn write_value(&self, encoding: &DefinitionEncoding, budget: &mut Budget<'_>, output: &mut Canonical<'_>) -> Result<(), UpdateError> {
                $($(if self.$field.len() > $max { return Err(UpdateError::LimitExceeded); })?)*
                budget.records(1)?;
                $(self.$field.write_value(encoding, budget, output)?;)*
                Ok(())
            }

            fn encode_value(&self, encoding: &DefinitionEncoding, budget: &mut Budget<'_>) -> Result<Self::Record, UpdateError> {
                $($(if self.$field.len() > $max { return Err(UpdateError::LimitExceeded); })?)*
                budget.records(1)?;
                Ok($wire { $($field: self.$field.encode_value(encoding, budget)?,)* })
            }

            fn decode_value(value: Self::Record, decoding: &DefinitionDecoding, budget: &mut Budget<'_>) -> Result<Self, UpdateError> {
                $($(if value.$field.len() > $max { return Err(UpdateError::LimitExceeded); })?)*
                budget.records(1)?;
                Ok(Self { $($field: <$ty>::decode_value(value.$field, decoding, budget)?,)* })
            }
        }
    };
}

macro_rules! variants {
    ($model:ident => $wire:ident { $($(#[$attr:meta])* $variant:ident : $ty:ty $(=> $max:expr)?),* $(,)? }) => {
        #[derive(Serialize, Deserialize)]
        enum $wire {
            $($variant($(#[$attr])* <$ty as WireValue>::Record),)*
        }

        impl WireValue for $model {
            type Record = $wire;

            fn encode_value(&self, encoding: &DefinitionEncoding, budget: &mut Budget<'_>) -> Result<Self::Record, UpdateError> {
                budget.records(1)?;
                budget.bytes(4)?;
                Ok(match self { $(Self::$variant(value) => { $(if value.len() > $max { return Err(UpdateError::LimitExceeded); })? $wire::$variant(value.encode_value(encoding, budget)?) },)* })
            }

            fn decode_value(value: Self::Record, decoding: &DefinitionDecoding, budget: &mut Budget<'_>) -> Result<Self, UpdateError> {
                budget.records(1)?;
                budget.bytes(4)?;
                Ok(match value { $($wire::$variant(value) => { $(if value.len() > $max { return Err(UpdateError::LimitExceeded); })? Self::$variant(<$ty>::decode_value(value, decoding, budget)?) },)* })
            }
        }
    };
}

record!(UpdateEvidence => UpdateEvidenceRecord {
    source_manifest: Option<SourceManifest>,
    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    sources: Vec<SourceRecord>,
    #[serde(deserialize_with = "crate::decode_limits::functions", serialize_with = "crate::decode_limits::write_functions")]
    bodies: Vec<BodyRecord> => MAX_APPLICATIONS,
    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    initializers: Vec<StaticInitializer>,
    #[serde(deserialize_with = "crate::decode_limits::functions", serialize_with = "crate::decode_limits::write_functions")]
    targets: Vec<CurrentTarget> => MAX_APPLICATIONS,
    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    selections: Vec<CallRequirement>,
});
record!(DemandEnvelope => DemandEnvelopeRecord {
    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    requirements: Vec<CallRequirement>,
});
record!(SourceRecord => SourceRecordWire {
    declaration: DefinitionId,

    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    tokens: Vec<SourceToken>,
    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    inputs: Vec<CanonicalOperand>,
    #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
    calls: Vec<CallRequirement> => MAX_NESTED,
    #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
    bodies: Vec<ConcreteFunctionIdentity> => MAX_NESTED,
});
record!(SourceToken => SourceTokenWire { kind: u32, text: String });

record!(BodyRecord => BodyRecordWire {
    requirement: BodyRequirement,
    classification: BodyClassification,
    signature: Signature,
    #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
    captures: Vec<Ty> => MAX_NESTED,
    initializer_code: Option<InitializerCode>,
    actual_format: u32,
    #[serde(deserialize_with = "crate::decode_limits::instructions", serialize_with = "crate::decode_limits::write_instructions")]
    actual_instructions: Vec<CanonicalInstruction>,
});
record!(InitializerCode => InitializerCodeWire {
    format: u32,
    #[serde(deserialize_with = "crate::decode_limits::instructions", serialize_with = "crate::decode_limits::write_instructions")]
    instructions: Vec<CanonicalInstruction>,
});
record!(BodyRequirement => BodyRequirementWire {
    origin: ConcreteFunctionIdentity,

    #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
    calls: Vec<CallRequirement> => MAX_NESTED,
});
record!(CanonicalInstruction => CanonicalInstructionWire {
    opcode: u32,
    #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
    operands: Vec<CanonicalOperand> => MAX_NESTED,
});
record!(StaticInitializer => StaticInitializerRecord {
    declaration: DefinitionId,
});
record!(CurrentTarget => CurrentTargetWire {
    application: ConcreteFunctionIdentity, body: ConcreteFunctionIdentity,
    module: u32, function: FunctionRef,
});
variants!(BodyClassification => BodyClassificationWire {
    Named: DefinitionId, Closure: ConcreteFunctionIdentity, Async: ConcreteFunctionIdentity,
    Resume: ConcreteFunctionIdentity, Adapter: ConcreteFunctionIdentity, StaticInitializer: DefinitionId,
    IntrinsicAdapter: ConcreteFunctionIdentity,
});
variants!(CanonicalOperand => CanonicalOperandWire {
    Local: u32, Block: u32, Representation: ValueType, Unsigned: u64, Signed: i64,
        #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
        Bytes: Vec<u8>,
    Declaration: DefinitionId, Type: Ty, Application: ConcreteFunctionIdentity, Call: u32, Table: InterfaceTableApplication,
});
record!(NativeWitness => NativeWitnessRecord { importer: ModuleIdentity, import: NativeImport });

variants!(CallRequirement => CallRequirementWire {
    Direct: ConcreteFunctionIdentity, Interface: Box<InterfaceCallContract>,
    RetainedBody: ConcreteFunctionIdentity, Native: Box<NativeWitness>, Operation: Box<NativeCallableApplication>,
    Construction: Box<ConstructionWitness>, Layout: Ty, Unknown: UnknownReason,
});

impl UpdateEvidenceRecord {
    /// Stream the exact fixed-width, little-endian record in field order. The
    /// caller supplies the same definition table used for the enclosing graph.
    pub fn write_canonical(
        value: &UpdateEvidence,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
        writer: &mut impl Write,
    ) -> Result<(), UpdateError> {
        let mut output = Canonical::new(Some(writer));
        value.write_value(encoding, budget, &mut output)?;
        output.finish()
    }

    /// Charge the dense logical representation. When requested, bind both the
    /// portable identity table and the evidence to the commitment, independently
    /// of dictionary indices and compression in the delivery format.
    pub fn account(
        value: &UpdateEvidence,
        budget: &mut Budget<'_>,
        commitment: Option<&mut dyn Write>,
    ) -> Result<(), UpdateError> {
        let encoding = accounting_encoding([value], budget)?;
        let mut output = Canonical::new(commitment);
        output.emit(&encoding.table)?;
        value.write_value(&encoding, budget, &mut output)?;
        output.finish()
    }

    pub fn encode(
        value: &UpdateEvidence,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        value.encode_value(encoding, budget)
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<UpdateEvidence, UpdateError> {
        UpdateEvidence::decode_value(self, decoding, budget)
    }
}

impl DemandEnvelopeRecord {
    pub fn encode(
        value: &DemandEnvelope,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        value.encode_value(encoding, budget)
    }

    pub fn decode(
        self,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<DemandEnvelope, UpdateError> {
        DemandEnvelope::decode_value(self, decoding, budget)
    }
}
