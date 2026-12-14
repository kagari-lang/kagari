use crate::exec_types::identity::wire_error;
use crate::native_import::{
    callables::NativeCallableApplication, wire::NativeCallableApplicationRecord,
};
use crate::updates::wire::shape::LeafShape;
use crate::{
    abi::representation::ValueType,
    call_contracts::{
        construction::evidence::ConstructionWitness,
        interface::InterfaceCallContract,
        wire::{InterfaceCallContractRecord, evidence::EvidenceRecord},
    },
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication,
        wire::module::{ConcreteFunctionIdentityRecord, InterfaceTableApplicationRecord},
    },
    ids::FunctionRef,
    native_import::{NativeImport, wire::NativeImportRecord},
    source::{manifest::SourceManifest, wire::SourceManifestRecord},
    updates::{
        UnknownReason,
        limits::{Budget, MAX_NESTED, MAX_RECORDS, UpdateError},
    },
};
use crate::{declarations::wire::native::SignatureRecord, type_wire::WireType};
use bincode::{DefaultOptions, ErrorKind as BinErrorKind, Options};
use kagari_base::identity::{
    ModuleIdentity,
    definition::DefinitionId,
    references::DefinitionReferenceError,
    wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
};
use kagari_types::{callable::Signature, ty::Ty};
use serde::{Serialize, de::DeserializeOwned};
use std::io::{BufWriter, Error as IoError, ErrorKind, Write};

/// The accounting and canonical fingerprint walks have identical charge points.
/// With no sink only sizes are needed. Leaves with their own conversion rules
/// still use their checked encoder, but never retain a second evidence tree.
pub(super) struct Canonical<'a>(Option<BufWriter<&'a mut dyn Write>>);

impl<'a> Canonical<'a> {
    pub(super) fn new(writer: Option<&'a mut dyn Write>) -> Self {
        // A single operand may otherwise issue several tiny writes to a hasher.
        Self(writer.map(BufWriter::new))
    }

    pub(super) fn emit(&mut self, value: &impl Serialize) -> Result<(), UpdateError> {
        if let Some(writer) = &mut self.0 {
            DefaultOptions::new()
                .with_fixint_encoding()
                .with_little_endian()
                .serialize_into(writer, value)
                .map_err(|error| match *error {
                    BinErrorKind::Io(cause) => write_error(cause),
                    _ => UpdateError::InvalidEvidence,
                })?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<(), UpdateError> {
        if let Some(writer) = &mut self.0 {
            writer.flush().map_err(write_error)?;
        }
        Ok(())
    }
}

fn write_error(error: IoError) -> UpdateError {
    match error.kind() {
        ErrorKind::FileTooLarge => UpdateError::LimitExceeded,
        _ => UpdateError::InvalidEvidence,
    }
}

pub(super) trait WireValue: Sized {
    type Record: Serialize + DeserializeOwned;

    fn encode_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError>;

    fn write_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
        output: &mut Canonical<'_>,
    ) -> Result<(), UpdateError> {
        output.emit(&self.encode_value(encoding, budget)?)
    }

    fn decode_value(
        value: Self::Record,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError>;
}

fn size(value: &impl Serialize, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    let bytes = DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
        .serialized_size(value)
        .map_err(|_| UpdateError::InvalidEvidence)?;
    budget.bytes(usize::try_from(bytes).map_err(|_| UpdateError::LimitExceeded)?)
}

impl WireValue for SourceManifest {
    type Record = SourceManifestRecord;

    fn encode_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError> {
        self.validate_limits(budget.cancel)?;
        budget.records(self.documents.len() + self.declarations.len())?;
        let record = SourceManifestRecord::encode(self, encoding, budget.cancel)?;
        size(&record, budget)?;
        Ok(record)
    }

    fn decode_value(
        value: Self::Record,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        budget.check()?;
        size(&value, budget)?;
        let result = value.decode(decoding, budget.cancel)?;
        budget.records(result.documents.len() + result.declarations.len())?;
        Ok(result)
    }
}

macro_rules! plain {
    ($($ty:ty),*) => { $(
        impl WireValue for $ty {
            type Record = Self;

            fn encode_value(&self, _: &DefinitionEncoding, budget: &mut Budget<'_>) -> Result<Self, UpdateError> {
                size(self, budget)?;
                Ok(self.clone())
            }

            fn write_value(&self, _: &DefinitionEncoding, budget: &mut Budget<'_>, output: &mut Canonical<'_>) -> Result<(), UpdateError> {
                size(self, budget)?;
                output.emit(self)
            }

            fn decode_value(value: Self, _: &DefinitionDecoding, budget: &mut Budget<'_>) -> Result<Self, UpdateError> {
                size(&value, budget)?;
                Ok(value)
            }
        }
    )* };
}

plain!(u32, u64, i64, String, FunctionRef, UnknownReason, ValueType);

impl WireValue for Vec<u8> {
    type Record = Self;

    fn encode_value(
        &self,
        _: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError> {
        charge_opaque_bytes(self.len(), budget)?;
        Ok(self.clone())
    }

    fn decode_value(
        value: Self::Record,
        _: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        charge_opaque_bytes(value.len(), budget)?;
        Ok(value)
    }
}

fn charge_opaque_bytes(len: usize, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    if len > MAX_NESTED {
        return Err(UpdateError::LimitExceeded);
    }
    // The enclosing operand is one record. Its opaque payload has no edges,
    // and the fixed-width length prefix and payload both count against bytes.
    budget.bytes(8 + len)
}

impl WireValue for DefinitionId {
    type Record = PortableDefinitionRef;

    fn encode_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError> {
        budget.bytes(4)?;
        encoding
            .reference(self)
            .map_err(wire_error)
            .map_err(Into::into)
    }

    fn decode_value(
        value: Self::Record,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        budget.bytes(4)?;
        decoding
            .resolve(value)
            .map_err(wire_error)
            .map_err(Into::into)
    }
}

impl WireValue for ModuleIdentity {
    type Record = PortableDefinitionRef;

    fn encode_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError> {
        DefinitionId::root(self.clone())
            .map_err(|_| UpdateError::LimitExceeded)?
            .encode_value(encoding, budget)
    }

    fn decode_value(
        value: Self::Record,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        let root = DefinitionId::decode_value(value, decoding, budget)?;
        if !root.is_root() {
            return Err(UpdateError::InvalidEvidence);
        }
        Ok(root.module().clone())
    }
}

impl<T: WireValue> WireValue for Vec<T> {
    type Record = Vec<T::Record>;

    fn write_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
        output: &mut Canonical<'_>,
    ) -> Result<(), UpdateError> {
        charge_sequence(self.len(), budget)?;
        output.emit(&(self.len() as u64))?;
        for value in self {
            value.write_value(encoding, budget, output)?;
        }
        Ok(())
    }

    fn encode_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError> {
        charge_sequence(self.len(), budget)?;
        self.iter()
            .map(|value| value.encode_value(encoding, budget))
            .collect()
    }

    fn decode_value(
        value: Self::Record,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        charge_sequence(value.len(), budget)?;
        value
            .into_iter()
            .map(|value| T::decode_value(value, decoding, budget))
            .collect()
    }
}

pub(super) fn charge_sequence(len: usize, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
    if len > MAX_RECORDS {
        return Err(UpdateError::LimitExceeded);
    }
    budget.records(len)?;
    budget.bytes(8)
}

impl<T: WireValue> WireValue for Option<T> {
    type Record = Option<T::Record>;

    fn write_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
        output: &mut Canonical<'_>,
    ) -> Result<(), UpdateError> {
        budget.bytes(1)?;
        output.emit(&self.is_some())?;
        if let Some(value) = self {
            value.write_value(encoding, budget, output)?;
        }
        Ok(())
    }

    fn encode_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError> {
        budget.bytes(1)?;
        self.as_ref()
            .map(|value| value.encode_value(encoding, budget))
            .transpose()
    }

    fn decode_value(
        value: Self::Record,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        budget.bytes(1)?;
        value
            .map(|value| T::decode_value(value, decoding, budget))
            .transpose()
    }
}

impl<T: WireValue> WireValue for Box<T> {
    type Record = Box<T::Record>;

    fn encode_value(
        &self,
        encoding: &DefinitionEncoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self::Record, UpdateError> {
        Ok(Box::new(self.as_ref().encode_value(encoding, budget)?))
    }

    fn decode_value(
        value: Self::Record,
        decoding: &DefinitionDecoding,
        budget: &mut Budget<'_>,
    ) -> Result<Self, UpdateError> {
        Ok(Box::new(T::decode_value(*value, decoding, budget)?))
    }
}

macro_rules! decode_leaf {
    ($value:ident, $decode:ident, $decoding:ident, $budget:ident) => {{
        let decoded = $value
            .$decode($decoding, $budget.cancel)
            .map_err(DefinitionReferenceError::from)?;
        decoded.check_leaf($budget)?;
        Ok(decoded)
    }};
    ($value:ident, $decode:ident, $decoding:ident, $budget:ident, $nodes:ident) => {{
        // These leaves charge only their type nodes after the wrapper. The flat
        // counts are exact for a successful decode, so charge before building Ty.
        $budget.records($value.$nodes())?;
        Ok($value
            .$decode($decoding, $budget.cancel)
            .map_err(DefinitionReferenceError::from)?)
    }};
}

macro_rules! leaf {
    ($model:ty, $wire:ty, $encode:ident, $decode:ident $(, $nodes:ident)?) => {
        impl WireValue for $model {
            type Record = $wire;

            fn encode_value(
                &self,
                encoding: &DefinitionEncoding,
                budget: &mut Budget<'_>,
            ) -> Result<Self::Record, UpdateError> {
                self.check_leaf(budget)?;
                budget.records(1)?;
                let value = <$wire>::$encode(self, encoding, budget.cancel)
                    .map_err(DefinitionReferenceError::from)?;
                size(&value, budget)?;
                Ok(value)
            }

            fn decode_value(
                value: Self::Record,
                decoding: &DefinitionDecoding,
                budget: &mut Budget<'_>,
            ) -> Result<Self, UpdateError> {
                budget.records(1)?;
                size(&value, budget)?;
                decode_leaf!(value, $decode, decoding, budget $(, $nodes)?)
            }
        }
    };
}

leaf!(Ty, WireType, encode, decode, node_count);
leaf!(Signature, SignatureRecord, encode, decode, type_node_count);
leaf!(
    ConcreteFunctionIdentity,
    ConcreteFunctionIdentityRecord,
    encode,
    decode
);
leaf!(
    InterfaceTableApplication,
    InterfaceTableApplicationRecord,
    encode,
    decode
);
leaf!(
    InterfaceCallContract,
    InterfaceCallContractRecord,
    encode,
    decode
);
leaf!(NativeImport, NativeImportRecord, encode, decode);
leaf!(
    NativeCallableApplication,
    NativeCallableApplicationRecord,
    encode,
    decode
);
leaf!(
    ConstructionWitness,
    EvidenceRecord,
    encode_construction,
    decode_construction
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::{CanonicalOperand, limits::Limits};
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{DefinitionKind, ModuleIdentity, wire::PortableDefinitionTable},
    };

    fn check_leaf_records<M: WireValue + PartialEq + std::fmt::Debug>(
        model: &M,
        records: usize,
        encoding: &DefinitionEncoding,
    ) {
        let cancel = CancellationToken::default();
        let decoding = encoding.table.decode().unwrap();
        let limits = |records| Limits {
            records,
            ..Limits::default()
        };
        let encode = || {
            model.encode_value(
                encoding,
                &mut Budget::new(limits(records), &cancel).unwrap(),
            )
        };
        let mut short = Budget::new(limits(records - 1), &cancel).unwrap();
        assert!(matches!(
            M::decode_value(encode().unwrap(), &decoding, &mut short),
            Err(UpdateError::LimitExceeded)
        ));
        let mut exact = Budget::new(limits(records), &cancel).unwrap();
        assert_eq!(
            &M::decode_value(encode().unwrap(), &decoding, &mut exact).unwrap(),
            model
        );
        assert_eq!(exact.records(1), Err(UpdateError::LimitExceeded));

        let record = encode().unwrap();
        cancel.cancel();
        assert!(matches!(
            M::decode_value(record, &decoding, &mut exact),
            Err(UpdateError::Cancelled)
        ));
    }

    #[test]
    fn opaque_operand_charges_one_record_and_all_wire_bytes() {
        let cancel = CancellationToken::default();
        let encoding = PortableDefinitionTable::encode([]).unwrap();
        let decoding = encoding.table.decode().unwrap();
        let operand = CanonicalOperand::Bytes(vec![0x5a; MAX_NESTED]);
        check_leaf_records(&operand, 1, &encoding);

        let limits = Limits {
            records: 1,
            bytes: 4 + 8 + MAX_NESTED,
            ..Limits::default()
        };
        let mut exact = Budget::new(limits, &cancel).unwrap();
        let encoded = operand.encode_value(&encoding, &mut exact).unwrap();
        assert_eq!(exact.bytes(1), Err(UpdateError::LimitExceeded));

        let mut short = Budget::new(
            Limits {
                bytes: limits.bytes - 1,
                ..limits
            },
            &cancel,
        )
        .unwrap();
        assert!(matches!(
            CanonicalOperand::decode_value(encoded, &decoding, &mut short),
            Err(UpdateError::LimitExceeded)
        ));

        let oversized = CanonicalOperand::Bytes(vec![0; MAX_NESTED + 1]);
        let mut budget = Budget::new(Limits::default(), &cancel).unwrap();
        assert!(matches!(
            oversized.encode_value(&encoding, &mut budget),
            Err(UpdateError::LimitExceeded)
        ));
    }

    #[test]
    fn flat_type_leaves_charge_each_node_once() {
        let root = DefinitionId::root(ModuleIdentity::single_file("update-types.kgr")).unwrap();
        let host = root.child(DefinitionKind::HostType, "Entity", 0).unwrap();
        let encoding = PortableDefinitionTable::encode([&host]).unwrap();
        let ty = Ty::tuple(vec![Ty::host(host.clone()), Ty::host(host)]);
        check_leaf_records(&ty, 1 + 3, &encoding);
        let signature = Signature {
            params: vec![ty.clone()],
            result: ty,
        };
        check_leaf_records(&signature, 1 + 3 + 3, &encoding);
    }
}
