//! Hash closed declarations independently of callback storage and source presentation.
use super::ProviderSpec;
use crate::{CompileResult, error::EmbeddingError};
use bincode::serialize_into;
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId, references::DefinitionReferences, wire::PortableDefinitionTable,
    },
};
use kagari_exec::declarations::{
    TypeDeclaration,
    collection::CollectionDemand,
    executable::ExecutableModule,
    wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
};
use kagari_exec::type_wire::WireType;
use std::{collections::BTreeSet, fmt::Debug};

/// Module resolution has assigned stable identities and declaration order.
/// Preserve field, variant and parameter order inside each declaration.
pub(super) fn registered(
    specs: &[ProviderSpec],
    demands: &[CollectionDemand],
    cancel: &CancellationToken,
) -> CompileResult<[u8; 32]> {
    let mut hasher = Hasher::new_derive_key("kagari registered module contracts v1");
    hasher.update(&(specs.len() as u64).to_le_bytes());
    for spec in specs {
        write_module(&mut hasher, &spec.executable, Some(&spec.dtos), cancel)?;
        serialize_into(&mut hasher, &spec.index_impls).map_err(|error| EmbeddingError::Source {
            message: format!("cannot fingerprint Index implementations: {error:?}"),
        })?;
        // Storage declarations are already ordered within this exact module.
        // Hash their transfer policy independently of Rust type identities.
        for entry in &spec.executable.native_storage {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            serialize_into(&mut hasher, &spec.snapshots.get(&entry.definition.name)).map_err(
                |error| EmbeddingError::Source {
                    message: format!("cannot fingerprint snapshot fields: {error:?}"),
                },
            )?;
        }
    }
    // Script-owned DTO authorizations belong to the source capture only.
    let registered = demands
        .iter()
        .filter(|demand| {
            specs
                .binary_search_by(|spec| spec.executable.identity.cmp(demand.owner.module()))
                .is_ok()
        })
        .cloned()
        .collect::<Vec<_>>();
    write_demands(&mut hasher, &registered, cancel)?;
    Ok(*hasher.finalize().as_bytes())
}

/// Include both required operations, even when no source body calls them.
pub(crate) fn write_demands(
    hasher: &mut Hasher,
    demands: &[CollectionDemand],
    cancel: &CancellationToken,
) -> CompileResult<()> {
    hasher.update(&(demands.len() as u64).to_le_bytes());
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
        serialize_into(
            &mut *hasher,
            &(
                &encoding.table,
                owner,
                &demand.field,
                demand.path(),
                collection,
                entries,
                CollectionDemand::CONSTRUCTOR,
                CollectionDemand::EXPORTER,
            ),
        )
        .map_err(|e| error(&e))?;
    }
    Ok(())
}

/// Authored captures already hash the full source containing Value schemas.
/// SDK registrations include those schemas directly, even for unused types.
pub(crate) fn write_module(
    hasher: &mut Hasher,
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
    serialize_into(
        &mut *hasher,
        &(
            &module.identity,
            &encoding.table,
            natives,
            storage,
            schemas,
            fields,
        ),
    )
    .map_err(|e| error(&e))?;
    if let Some(values) = values {
        serialize_into(hasher, &types(values)?).map_err(|e| error(&e))?;
    }
    Ok(())
}
