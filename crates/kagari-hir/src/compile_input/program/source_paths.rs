//! Validate authored providers' paths once all checked Host schemas are available.

use super::{AdmissionError, CheckedModule};
use crate::{
    collections::{HashMap, HashSet},
    lower::ModuleInputKind,
    typeck::native_contracts::NativeContractCheck,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        scoped::DefinitionReferences,
        table::{DefinitionId, DefinitionTable},
    },
};
use kagari_types::declaration::{
    TypeDeclaration,
    path::{HostPathDeclaration, HostPathSegmentDeclaration},
};

pub(super) fn validate(
    modules: &[CheckedModule<'_>],
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    if !modules
        .iter()
        .any(|module| is_authored(module) && !module.registered_host_paths().is_empty())
    {
        return Ok(());
    }
    let schemas: HashMap<_, _> = modules
        .iter()
        .flat_map(|module| module.registered_host_schemas())
        .map(|schema| (schema.declaration, schema))
        .collect();
    for module in modules.iter().filter(|module| is_authored(module)) {
        let definitions = module.environment().definitions();
        for path in module.registered_host_paths() {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let closure = schema_closure(&schemas, path, definitions, cancel)?;
            path.contract(&closure, definitions).map_err(|_| {
                AdmissionError::InvalidModule(
                    "provider path disagrees with checked Host schemas or access",
                )
            })?;
            validate_explicit_types(module, path, cancel)?;
        }
        for native in module.registration.source_natives.values() {
            if let Some(operation) = &native.path_operation {
                cancel.check().map_err(|_| AdmissionError::Cancelled)?;
                let closure = schema_closure(&schemas, &operation.path, definitions, cancel)?;
                native
                    .validate_path_operation(&closure, definitions)
                    .map_err(|_| {
                        AdmissionError::InvalidModule(
                            "Native signature does not match the registered Host path operation",
                        )
                    })?;
            }
        }
    }
    Ok(())
}

fn is_authored(module: &CheckedModule<'_>) -> bool {
    module.lowered.input_kind == ModuleInputKind::Source
}

fn validate_explicit_types(
    module: &CheckedModule<'_>,
    path: &HostPathDeclaration,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    let environment = module.environment();
    let check = NativeContractCheck {
        declarations: environment.declarations(),
        catalog: environment.aggregates(),
        cancel,
        legacy_implicit_self: false,
    };
    for segment in &path.segments {
        let types = match segment {
            HostPathSegmentDeclaration::Field(_) => continue,
            HostPathSegmentDeclaration::Index(step) => [
                Some(&step.collection),
                Some(&step.index),
                Some(&step.result),
            ],
            HostPathSegmentDeclaration::Virtual(step) => [Some(&step.result), None, None],
        };
        for ty in types.into_iter().flatten() {
            check
                .validate_concrete_type(ty)
                .map_err(AdmissionError::evidence_mapping)?;
        }
    }
    Ok(())
}

fn schema_closure(
    schemas: &HashMap<DefinitionId, &TypeDeclaration>,
    path: &HostPathDeclaration,
    definitions: &DefinitionTable,
    cancel: &CancellationToken,
) -> Result<Vec<TypeDeclaration>, AdmissionError> {
    let mut pending = Vec::new();
    collect_host_ids(path, &mut pending, definitions, cancel)?;
    let mut seen = HashSet::default();
    let mut result = Vec::new();
    while let Some(id) = pending.pop() {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        if !seen.insert(id) {
            continue;
        }
        let schema = schemas.get(&id).ok_or(AdmissionError::InvalidModule(
            "provider path has no checked Host schema for a referenced type",
        ))?;
        collect_host_ids(*schema, &mut pending, definitions, cancel)?;
        result.push((*schema).clone());
    }
    Ok(result)
}

fn collect_host_ids(
    record: &impl DefinitionReferences,
    pending: &mut Vec<DefinitionId>,
    definitions: &DefinitionTable,
    cancel: &CancellationToken,
) -> Result<(), AdmissionError> {
    record
        .visit_definition_ids(
            &mut |id| {
                let view = definitions.resolve(*id)?;
                if view
                    .last()
                    .is_some_and(|part| part.kind == DefinitionKind::HostType)
                {
                    pending.push(*id);
                }
                Ok(())
            },
            cancel,
        )
        .map_err(AdmissionError::evidence_mapping)
}
