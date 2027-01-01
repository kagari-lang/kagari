//! Inverse of the registration transfer writer. Each module and adapter
//! owns a separate definition table. References never cross those boundaries.

use super::{MAGIC, invalid, validation};
#[cfg(feature = "std-collections")]
use crate::module::map_target;
use crate::{
    Result,
    module::{
        HostContract, ProviderSpec,
        fingerprint::{self, Records},
    },
};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::wire::{DefinitionDecoding, PortableDefinitionTable},
};
use kagari_compiler::source::COMPILER_FINGERPRINT;
#[cfg(feature = "std-collections")]
use kagari_exec::type_wire::WireType;
use kagari_exec::{
    declarations::{
        TypeDeclaration,
        collection::CollectionDemand,
        executable::ExecutableModule,
        host::HostFieldRef,
        wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
    },
    decode_limits::{MAX_MODULES, MAX_NESTED_RECORDS},
    record_io::Comparison,
};
use postcard::{take_from_bytes, to_io};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    io::{self, Error as IoError},
};

pub(super) fn read(bytes: &[u8], cancel: &CancellationToken) -> Result<HostContract> {
    cancel.check()?;
    if bytes.len() > HostContract::MAX_BYTES {
        return Err(invalid("byte limit exceeded"));
    }
    let (expected, payload) = bytes
        .strip_prefix(MAGIC)
        .and_then(|body| body.strip_prefix(COMPILER_FINGERPRINT.as_bytes()))
        .and_then(|body| body.split_first_chunk::<32>())
        .ok_or_else(|| invalid("unsupported header or compiler identity"))?;
    if &super::digest(payload, cancel)? != expected {
        return Err(invalid("fingerprint mismatch"));
    }
    let (specs, demands) = declarations(payload, cancel)?;
    // Re-encoding also rejects redundant table entries and noncanonical
    // dictionaries that resolve to exactly the same declarations.
    let mut check = Check {
        wire: Comparison::new(payload),
        key: Hasher::new_derive_key(fingerprint::CONTRACT_DOMAIN),
    };
    fingerprint::write_registered(&mut check, &specs, &demands, cancel)?;
    cancel.check()?;
    if !check.wire.matches() {
        return Err(invalid("noncanonical declaration encoding"));
    }
    Ok(HostContract {
        specs: specs.into(),
        demands: demands.into(),
        fingerprint: *check.key.finalize().as_bytes(),
    })
}

/// Both export and import must respect actual dictionary expansion limits.
/// Only an independent input needs its canonical projection reconstructed.
pub(super) fn declarations(
    payload: &[u8],
    cancel: &CancellationToken,
) -> Result<(Vec<ProviderSpec>, Vec<CollectionDemand>)> {
    let mut input = Input {
        bytes: payload,
        cancel,
    };
    let specs = input.records(MAX_MODULES, Input::module)?;
    let demands = input.records(MAX_NESTED_RECORDS, Input::demand)?;
    if !input.bytes.is_empty() {
        return Err(invalid("trailing bytes"));
    }
    validation::check(&specs, &demands, cancel)?;
    cancel.check()?;
    Ok((specs, demands))
}

struct Input<'a> {
    bytes: &'a [u8],
    cancel: &'a CancellationToken,
}

// Compare transfer bytes and derive the semantic key in one projection.
struct Check<'a> {
    wire: Comparison<'a>,
    key: Hasher,
}

impl Records for Check<'_> {
    fn record(&mut self, value: &impl Serialize) -> io::Result<()> {
        to_io(value, &mut self.wire).map_err(IoError::other)?;
        self.key.record(value)
    }
}

impl Input<'_> {
    fn record<T: DeserializeOwned>(&mut self) -> Result<T> {
        self.cancel.check()?;
        let (record, rest) = take_from_bytes(self.bytes).map_err(invalid)?;
        self.bytes = rest;
        Ok(record)
    }

    fn records<T>(
        &mut self,
        limit: usize,
        mut read: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let count = self.record::<u64>()?;
        if count > limit as u64 {
            return Err(invalid("record count limit exceeded"));
        }
        let mut records = Vec::new();
        for _ in 0..count {
            self.cancel.check()?;
            records.push(read(self)?);
        }
        Ok(records)
    }

    fn definitions(&mut self) -> Result<DefinitionDecoding> {
        self.record::<PortableDefinitionTable>()?
            .decode(self.cancel)
            .map_err(invalid)
    }

    fn types(&mut self, definitions: &DefinitionDecoding) -> Result<Vec<TypeDeclaration>> {
        self.records(MAX_NESTED_RECORDS, |input| {
            input
                .record::<TypeDeclarationRecord>()?
                .decode(definitions, input.cancel)
                .map_err(invalid)
        })
    }

    fn module(&mut self) -> Result<ProviderSpec> {
        let identity = self.record()?;
        let definitions = self.definitions()?;
        let native_declarations = self.records(MAX_NESTED_RECORDS, |input| {
            input
                .record::<NativeDeclarationRecord>()?
                .decode(&definitions, input.cancel)
                .map_err(invalid)
        })?;
        let native_storage = self.types(&definitions)?;
        let host_schemas = self.types(&definitions)?;
        let host_fields = self.records(MAX_NESTED_RECORDS, |input| {
            let field = definitions.resolve(input.record()?).map_err(invalid)?;
            HostFieldRef::new(field).map_err(invalid)
        })?;
        let records = self.types(&definitions)?;
        let index_impls = self
            .records(MAX_NESTED_RECORDS, Self::record)?
            .into_iter()
            .collect();
        let mut snapshots = BTreeMap::new();
        for item in &native_storage {
            if self.record::<Option<()>>()?.is_some() {
                let pairs = self.records(MAX_NESTED_RECORDS, Self::record::<(String, usize)>)?;
                snapshots.insert(item.definition.name.clone(), pairs.into_iter().collect());
            }
        }
        Ok(ProviderSpec {
            executable: ExecutableModule {
                identity,
                native_declarations,
                native_storage,
                host_schemas,
                host_fields,
            },
            records,
            index_impls,
            snapshots,
        })
    }

    #[cfg(feature = "std-collections")]
    fn demand(&mut self) -> Result<CollectionDemand> {
        let definitions = self.definitions()?;
        let owner = definitions.resolve(self.record()?).map_err(invalid)?;
        let (field, path) = self.record::<(String, String)>()?;
        let collection = self
            .record::<WireType>()?
            .decode(&definitions, self.cancel)
            .map_err(invalid)?;
        let entries = self
            .record::<WireType>()?
            .decode(&definitions, self.cancel)
            .map_err(invalid)?;
        let (constructor, exporter) = self.record::<(String, String)>()?;
        let (registered, target) = map_target();
        if path != registered
            || constructor != CollectionDemand::CONSTRUCTOR
            || exporter != CollectionDemand::EXPORTER
        {
            return Err(invalid("unsupported collection adapter"));
        }
        CollectionDemand::new(owner, &field, registered, target, entries)
            .filter(|demand| demand.collection == collection)
            .ok_or_else(|| invalid("inconsistent collection adapter"))
    }

    #[cfg(not(feature = "std-collections"))]
    fn demand(&mut self) -> Result<CollectionDemand> {
        Err(invalid("collection adapter requires std-collections"))
    }
}
