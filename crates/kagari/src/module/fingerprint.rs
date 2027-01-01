//! Hash closed declarations independently of callback storage and source presentation.
use super::ProviderSpec;
use crate::{CompileResult, error::EmbeddingError};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId, references::DefinitionReferences, wire::PortableDefinitionTable,
    },
};
use kagari_exec::{
    canonical,
    declarations::{
        TypeDeclaration,
        collection::CollectionDemand,
        executable::ExecutableModule,
        wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
    },
    type_wire::WireType,
};
use serde::Serialize;
use std::{collections::BTreeSet, fmt::Debug, io};

pub(super) const CONTRACT_DOMAIN: &str = "kagari registered module contracts v1";

/// Module resolution has assigned stable identities and declaration order.
/// Preserve field, variant and parameter order inside each declaration.
pub(super) fn registered(
    specs: &[ProviderSpec],
    demands: &[CollectionDemand],
    cancel: &CancellationToken,
) -> CompileResult<[u8; 32]> {
    let mut hasher = Hasher::new_derive_key(CONTRACT_DOMAIN);
    write_registered(&mut hasher, specs, demands, cancel)?;
    Ok(*hasher.finalize().as_bytes())
}

/// One declaration traversal. The destination chooses the representation.
pub(crate) trait Records {
    fn record(&mut self, value: &impl Serialize) -> io::Result<()>;
}

impl Records for Hasher {
    fn record(&mut self, value: &impl Serialize) -> io::Result<()> {
        canonical::write(self, value)
    }
}

pub(super) fn write_registered(
    output: &mut impl Records,
    specs: &[ProviderSpec],
    demands: &[CollectionDemand],
    cancel: &CancellationToken,
) -> CompileResult<()> {
    count(output, specs.len())?;
    for spec in specs {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        write_module(output, &spec.executable, Some(&spec.records), cancel)?;
        output
            .record(&spec.index_impls)
            .map_err(|error| EmbeddingError::Source {
                message: format!("cannot fingerprint Index implementations: {error:?}"),
            })?;
        // Storage declarations are already ordered within this exact module.
        // Hash their transfer policy independently of Rust type identities.
        for entry in &spec.executable.native_storage {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            output
                .record(&spec.snapshots.get(&entry.definition.name))
                .map_err(|error| EmbeddingError::Source {
                    message: format!("cannot fingerprint snapshot fields: {error:?}"),
                })?;
        }
    }
    write_demands(output, demands, cancel)
}

fn count(output: &mut impl Records, len: usize) -> CompileResult<()> {
    output
        .record(&(len as u64))
        .map_err(|error| EmbeddingError::Source {
            message: format!("cannot write provider record count: {error}"),
        })
}

/// Include both required operations, even when no source body calls them.
pub(crate) fn write_demands(
    output: &mut impl Records,
    demands: &[CollectionDemand],
    cancel: &CancellationToken,
) -> CompileResult<()> {
    count(output, demands.len())?;
    for demand in demands {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let error = |error: &dyn Debug| {
            if cancel.check().is_err() {
                EmbeddingError::Cancelled
            } else {
                EmbeddingError::Source {
                    message: format!("cannot fingerprint {demand}: {error:?}"),
                }
            }
        };
        let mut ids = BTreeSet::from([demand.owner.clone()]);
        for ty in [&demand.collection, &demand.entries] {
            ty.visit_definition_ids(
                &mut |id| {
                    ids.insert(id.clone());
                    Ok(())
                },
                cancel,
            )
            .map_err(|e| error(&e))?;
        }
        let encoding = PortableDefinitionTable::encode(&ids).map_err(|e| error(&e))?;
        let owner = encoding.reference(&demand.owner).map_err(|e| error(&e))?;
        let collection =
            WireType::encode(&demand.collection, &encoding, cancel).map_err(|e| error(&e))?;
        let entries =
            WireType::encode(&demand.entries, &encoding, cancel).map_err(|e| error(&e))?;
        output
            .record(&(
                &encoding.table,
                owner,
                &demand.field,
                demand.path(),
                collection,
                entries,
                CollectionDemand::CONSTRUCTOR,
                CollectionDemand::EXPORTER,
            ))
            .map_err(|e| error(&e))?;
    }
    Ok(())
}

/// Authored captures already hash the full source containing Value schemas.
/// SDK registrations include those schemas directly, even for unused types.
pub(crate) fn write_module(
    output: &mut impl Records,
    module: &ExecutableModule,
    values: Option<&[TypeDeclaration]>,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    let error = |error: &dyn Debug| {
        if cancel.check().is_err() {
            EmbeddingError::Cancelled
        } else {
            EmbeddingError::Source {
                message: format!("cannot fingerprint provider {}: {error:?}", module.identity),
            }
        }
    };
    let mut ids = BTreeSet::new();
    let mut collect = |id: &DefinitionId| {
        ids.insert(id.clone());
        Ok(())
    };
    module
        .visit_definition_ids(&mut collect, cancel)
        .map_err(|e| error(&e))?;
    for item in values.unwrap_or_default() {
        item.visit_definition_ids(&mut collect, cancel)
            .map_err(|e| error(&e))?;
    }
    let encoding = PortableDefinitionTable::encode(&ids).map_err(|e| error(&e))?;
    let natives = module
        .native_declarations
        .iter()
        .map(|item| NativeDeclarationRecord::encode(item, &encoding, cancel))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| error(&e))?;
    let types = |items: &[TypeDeclaration]| {
        items
            .iter()
            .map(|item| TypeDeclarationRecord::encode(item, &encoding, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| error(&e))
    };
    let storage = types(&module.native_storage)?;
    let schemas = types(&module.host_schemas)?;
    let mut fields = Vec::with_capacity(module.host_fields.len());
    for field in &module.host_fields {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        fields.push(encoding.reference(field.field()).map_err(|e| error(&e))?);
    }
    output
        .record(&(
            &module.identity,
            &encoding.table,
            natives,
            storage,
            schemas,
            fields,
        ))
        .map_err(|e| error(&e))?;
    if let Some(values) = values {
        output.record(&types(values)?).map_err(|e| error(&e))?;
    }
    Ok(())
}
