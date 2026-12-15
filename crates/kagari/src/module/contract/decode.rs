//! Inverse of the registration fingerprint writer. Each module and adapter
//! owns a separate definition table. References never cross those boundaries.

use super::{MAGIC, invalid, validation};
#[cfg(feature = "std-collections")]
use crate::module::map_target;
use crate::{
    Result,
    module::{HostContract, ProviderSpec, fingerprint},
};
use bincode::{DefaultOptions, Options};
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
    source::MAX_SOURCE_BYTES,
};
use serde::de::DeserializeOwned;
use std::{
    collections::BTreeMap,
    io::{self, Error as IoError, Read},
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
    let mut hash = Hasher::new_derive_key(fingerprint::CONTRACT_DOMAIN);
    for chunk in payload.chunks(64 * 1024) {
        cancel.check()?;
        hash.update(chunk);
    }
    if hash.finalize().as_bytes() != expected {
        return Err(invalid("fingerprint mismatch"));
    }
    let mut input = Input {
        bytes: payload,
        cancel,
        names: MAX_SOURCE_BYTES,
    };
    let decoded = input.contract(expected);
    cancel.check()?;
    decoded
}

struct Input<'a> {
    bytes: &'a [u8],
    cancel: &'a CancellationToken,
    names: usize,
}

impl Read for Input<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.cancel
            .check()
            .map_err(|_| IoError::other("cancelled"))?;
        self.bytes.read(buffer)
    }
}

impl Input<'_> {
    fn contract(&mut self, expected: &[u8; 32]) -> Result<HostContract> {
        let specs = self.records(MAX_MODULES, Self::module)?;
        let demands = self.records(MAX_NESTED_RECORDS, Self::demand)?;
        if !self.bytes.is_empty() {
            return Err(invalid("trailing bytes"));
        }
        validation::check(&specs, &demands, self.cancel)?;
        // Re-encoding also rejects redundant table entries and noncanonical
        // dictionaries that resolve to exactly the same declarations.
        let fingerprint = fingerprint::registered(&specs, &demands, self.cancel)?;
        if &fingerprint != expected {
            return Err(invalid("noncanonical declaration encoding"));
        }
        Ok(HostContract {
            specs: specs.into(),
            demands: demands.into(),
            fingerprint,
        })
    }

    fn record<T: DeserializeOwned>(&mut self) -> Result<T> {
        DefaultOptions::new()
            .with_fixint_encoding()
            .with_limit(self.bytes.len() as u64)
            .deserialize_from(self)
            .map_err(invalid)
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
        let before = self.bytes.len();
        let table = self.record::<PortableDefinitionTable>()?;
        let size = before - self.bytes.len();
        // Charge an upper bound on expanded symbols across *all* tables.
        // The table checks its own dictionary before materializing any IDs.
        let mut budget = size.min(self.names);
        while !table.within_expanded_name_limit(size, budget, self.cancel)? {
            if budget == self.names {
                return Err(invalid("expanded definition names exceed limit"));
            }
            budget = (2 * budget).min(self.names);
        }
        self.names -= budget;
        table.decode().map_err(invalid)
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
        let dtos = self.types(&definitions)?;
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
            dtos,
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
