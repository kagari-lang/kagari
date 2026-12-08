//! File-local identity codecs. Decode with a byte-limited outer artifact codec;
//! these records additionally bound every vector and all conversion work. No
//! completeness, native trust or successful verification flag is serialized.
use crate::native_import::callables::NativeCallableApplication;

pub(super) mod shape;
mod values;
use crate::{
    call_contracts::{
        construction::evidence::ConstructionWitness, interface::InterfaceCallContract,
    },
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    ids::FunctionRef,
    native_import::NativeImport,
    source::manifest::SourceManifest,
    updates::{
        BodyClassification, BodyRecord, BodyRequirement, CallRequirement, CanonicalInstruction,
        CanonicalOperand, CurrentTarget, DemandEnvelope, NativeWitness, SourceRecord, SourceToken,
        StaticInitializer, UnknownReason, UpdateEvidence,
        limits::{Budget, MAX_APPLICATIONS, MAX_NESTED, UpdateError},
    },
};
use bincode::{DefaultOptions, Options};
use kagari_base::identity::{
    ModuleIdentity,
    definition::DefinitionId,
    wire::{DefinitionDecoding, DefinitionEncoding},
};
use kagari_types::{callable::Signature, ty::Ty};
use serde::{Deserialize, Serialize};

fn canonical_key<T: WireValue>(
    value: &T,
    encoding: &DefinitionEncoding,
    budget: &mut Budget<'_>,
) -> Result<Vec<u8>, UpdateError> {
    let record = value.encode_value(encoding, budget)?;
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .serialize(&record)
        .map_err(|_| UpdateError::InvalidEvidence)
}

pub(crate) fn body_key(
    value: &BodyRequirement,
    encoding: &DefinitionEncoding,
    budget: &mut Budget<'_>,
) -> Result<Vec<u8>, UpdateError> {
    canonical_key(value, encoding, budget)
}

pub(crate) fn call_key(
    value: &CallRequirement,
    encoding: &DefinitionEncoding,
    budget: &mut Budget<'_>,
) -> Result<Vec<u8>, UpdateError> {
    canonical_key(value, encoding, budget)
}

pub(crate) fn application_key(
    value: &ConcreteFunctionIdentity,
    encoding: &DefinitionEncoding,
    budget: &mut Budget<'_>,
) -> Result<Vec<u8>, UpdateError> {
    canonical_key(value, encoding, budget)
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

use values::WireValue;

macro_rules! record {
    ($model:ident => $wire:ident { $($(#[$attr:meta])* $field:ident : $ty:ty $(=> $max:expr)?),* $(,)? }) => {
        #[derive(Serialize, Deserialize)]
        pub struct $wire {
            $($(#[$attr])* $field: <$ty as WireValue>::Record,)*
        }

        impl WireValue for $model {
            type Record = $wire;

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
    #[serde(deserialize_with = "crate::decode_limits::functions", serialize_with = "crate::decode_limits::write_functions")]
    applications: Vec<ConcreteFunctionIdentity> => MAX_APPLICATIONS,
    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    bodies: Vec<BodyRequirement>,
    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    requirements: Vec<CallRequirement>,
});
record!(SourceRecord => SourceRecordWire {
    declaration: DefinitionId,

    #[serde(deserialize_with = "crate::decode_limits::table", serialize_with = "crate::decode_limits::write_table")]
    tokens: Vec<SourceToken>,
    #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
    inputs: Vec<CanonicalOperand> => MAX_NESTED,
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
    format: u32,
    #[serde(deserialize_with = "crate::decode_limits::instructions", serialize_with = "crate::decode_limits::write_instructions")]
    instructions: Vec<CanonicalInstruction>,
    actual_format: u32,
    #[serde(deserialize_with = "crate::decode_limits::instructions", serialize_with = "crate::decode_limits::write_instructions")]
    actual_instructions: Vec<CanonicalInstruction>,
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
    Local: u32, Block: u32, Unsigned: u64, Signed: i64,
        #[serde(deserialize_with = "crate::decode_limits::nested", serialize_with = "crate::decode_limits::write_nested")]
        Bytes: Vec<u8> => MAX_NESTED,
    Declaration: DefinitionId, Type: Ty, Application: ConcreteFunctionIdentity, Call: u32, Table: InterfaceTableApplication,
});
record!(NativeWitness => NativeWitnessRecord { importer: ModuleIdentity, import: NativeImport });

variants!(CallRequirement => CallRequirementWire {
    Direct: ConcreteFunctionIdentity, Interface: Box<InterfaceCallContract>,
    RetainedBody: ConcreteFunctionIdentity, Native: Box<NativeWitness>, Operation: Box<NativeCallableApplication>,
    Construction: Box<ConstructionWitness>, Layout: Ty, Unknown: UnknownReason,
});

impl UpdateEvidenceRecord {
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
