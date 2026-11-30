//! Import a provider batch once before attaching its records to source lowering.
use crate::{
    collections::{HashMap, HashSet},
    native::source_headers::SourceHeaders,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, map::DefinitionContext, mapping::DefinitionMappingError,
        metadata::DefinitionMetadata, table::DefinitionTable,
    },
};
use kagari_types::declaration::{
    applications::ApplicationValidator,
    module::{DeclarationError, ModuleDecl},
    native::NativeTypeConstructor,
};
use kagari_types::range::RangeKind;
use std::sync::Arc;

/// Adopt project registrations into one retained prefix with their implicit names.
/// Adoption establishes scoped identity, not the validity of a selected type application.
pub(crate) fn adopt(
    providers: &[Arc<DefinitionMetadata<ModuleDecl>>],
    context: &DefinitionContext,
    cancel: &CancellationToken,
) -> Result<Vec<Arc<DefinitionMetadata<ModuleDecl>>>, DeclarationError> {
    let records = import_records(providers.iter().map(Arc::as_ref), context, cancel)?;
    checked_records(records, context.snapshot(), cancel)
}

fn import_records<'a>(
    providers: impl IntoIterator<Item = &'a DefinitionMetadata<ModuleDecl>>,
    context: &DefinitionContext,
    cancel: &CancellationToken,
) -> Result<Vec<ModuleDecl>, DeclarationError> {
    check_cancel(cancel)?;
    let mut identities = HashSet::default();
    let mut records = Vec::new();
    for provider in providers {
        check_cancel(cancel)?;
        if !identities.insert(&provider.records().identity) {
            return Err(DeclarationError(format!(
                "duplicate native provider module {}",
                provider.records().identity
            )));
        }
        provider
            .records()
            .validate_source_names(provider.definitions(), cancel)?;
        let imported = provider.import_into(context, cancel).map_err(invalid)?;
        imported.records().collect_definitions(context)?;
        records.push(imported.into_records());
    }
    check_cancel(cancel)?;
    if !records.is_empty() {
        for constructor in RangeKind::ALL
            .into_iter()
            .map(NativeTypeConstructor::Range)
            .chain([NativeTypeConstructor::String])
        {
            context
                .intern(&constructor.declaration())
                .map_err(|error| invalid(error.into()))?;
        }
    }
    Ok(records)
}

/// A preview has no project type checker to validate its selected types.
pub(crate) fn validate_preview<'a>(
    providers: impl IntoIterator<Item = &'a DefinitionMetadata<ModuleDecl>>,
    context: &DefinitionContext,
    headers: &SourceHeaders,
    cancel: &CancellationToken,
) -> Result<(), DeclarationError> {
    let records = import_records(providers, context, cancel)?;
    let identities: HashSet<_> = records.iter().map(|module| &module.identity).collect();
    let mut traits = HashMap::default();
    let mut types = HashMap::default();
    for module in &records {
        let owner = &module.identity;
        let mut names = HashSet::default();
        let root = context
            .intern_root(owner)
            .map_err(|e| DeclarationError(e.to_string()))?;
        for ty in &module.types {
            if !names.insert(&ty.name) {
                return Err(DeclarationError(format!(
                    "{owner}: duplicate type {}",
                    ty.name
                )));
            }
            let id = context
                .intern_child(root, ty.kind.definition_kind(), &ty.name, 0)
                .map_err(|e| DeclarationError(e.to_string()))?;
            types.insert(id, (ty.kind, ty.generic_params.len()));
        }
        for item in &module.traits {
            if !names.insert(&item.name) {
                return Err(DeclarationError(format!(
                    "{owner}: duplicate type {}",
                    item.name
                )));
            }
            let id = context
                .intern_child(root, DefinitionKind::Trait, &item.name, 0)
                .map_err(|e| DeclarationError(e.to_string()))?;
            traits.insert(id, item);
        }
    }
    let definitions = context.snapshot();
    let source = |id, kind, arity| {
        definitions
            .resolve(id)
            .is_ok_and(|v| !identities.contains(v.module()))
            && headers.matches(&definitions, id, kind, arity)
    };
    let applications = ApplicationValidator::new(
        cancel,
        |id| traits.get(id).copied(),
        |id| types.get(id).copied(),
    )
    .for_registration(&source);
    for module in &records {
        applications.module(module).map_err(|e| {
            DeclarationError(format!(
                "{}: signature does not match selected type declarations: {e:?}",
                module.identity
            ))
        })?;
    }
    checked_records(records, definitions, cancel).map(|_| ())
}

fn checked_records(
    records: Vec<ModuleDecl>,
    definitions: DefinitionTable,
    cancel: &CancellationToken,
) -> Result<Vec<Arc<DefinitionMetadata<ModuleDecl>>>, DeclarationError> {
    check_cancel(cancel)?;
    records
        .into_iter()
        .map(|records| {
            DefinitionMetadata::checked(definitions.clone(), records, cancel)
                .map(Arc::new)
                .map_err(invalid)
        })
        .collect()
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), DeclarationError> {
    cancel
        .check()
        .map_err(|_| DeclarationError("native provider adoption cancelled".into()))
}

fn invalid(error: DefinitionMappingError) -> DeclarationError {
    DeclarationError(format!("native provider adoption: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::render::declaration_source;
    use crate::tests::standard::standard_modules;
    use kagari_common::identity::{DefinitionKind, ModuleIdentity, scoped::DefinitionReferences};

    #[test]
    fn provider_batch_adoption_retains_one_analysis_scope_and_checks_failure() {
        let cancel = CancellationToken::default();
        // Alternate providers from independent writers to exercise cross-provider adoption.
        let left = standard_modules();
        let right_context = DefinitionContext::new().unwrap();
        let right = adopt(&left, &right_context, &cancel).unwrap();
        assert_ne!(left[0].definitions().id(), right[0].definitions().id());
        let providers = left
            .iter()
            .zip(right)
            .enumerate()
            .map(
                |(index, (left, right))| {
                    if index % 2 == 0 { left.clone() } else { right }
                },
            )
            .collect::<Vec<_>>();
        let context = DefinitionContext::new().unwrap();
        let adopted = adopt(&providers, &context, &cancel).unwrap();
        let retained = adopted[0].definitions().clone();
        for (original, adopted_module) in providers.iter().zip(&adopted) {
            assert_eq!(adopted_module.definitions().id(), retained.id());
            assert_eq!(adopted_module.definitions().len(), retained.len());
            assert_eq!(
                original.records().identity,
                adopted_module.records().identity
            );
            assert_eq!(
                declaration_source(original, &providers).unwrap().text,
                declaration_source(adopted_module, &adopted).unwrap().text,
            );
        }
        let again = adopt(&providers, &context, &cancel).unwrap();
        assert_eq!(retained.len(), again[0].definitions().len());
        let references = |module: &DefinitionMetadata<ModuleDecl>| {
            let mut references = vec![];
            module
                .records()
                .visit_definition_ids(
                    &mut |id| {
                        references.push(*id);
                        Ok(())
                    },
                    &cancel,
                )
                .unwrap();
            references
        };
        for (first, second) in adopted.iter().zip(&again) {
            assert_eq!(references(first), references(second));
        }
        let root = context
            .intern_root(&ModuleIdentity::single_file("later"))
            .unwrap();
        let later = context
            .intern_child(root, DefinitionKind::Function, "new", 0)
            .unwrap();
        assert!(retained.resolve(later).is_err());
        assert!(
            adopt(
                &[providers[0].clone(), providers[0].clone()],
                &context,
                &cancel
            )
            .is_err()
        );
        cancel.cancel();
        assert!(adopt(&providers, &context, &cancel).is_err());
        assert!(adopt(&[], &context, &cancel).is_err());
        assert!(
            adopted
                .iter()
                .all(|module| module.definitions().len() == retained.len())
        );
    }
}
