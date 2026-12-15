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
    executable::ExecutableModule,
    wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
};
use std::{collections::BTreeSet, fmt::Debug};

/// Module resolution has assigned stable identities and declaration order.
/// Preserve field, variant and parameter order inside each declaration.
pub(super) fn registered(
    specs: &[ProviderSpec],
    cancel: &CancellationToken,
) -> CompileResult<[u8; 32]> {
    let mut hasher = Hasher::new_derive_key("kagari registered module contracts v1");
    hasher.update(&(specs.len() as u64).to_le_bytes());
    for spec in specs {
        write_module(&mut hasher, &spec.executable, Some(&spec.dtos), cancel)?;
    }
    Ok(*hasher.finalize().as_bytes())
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
