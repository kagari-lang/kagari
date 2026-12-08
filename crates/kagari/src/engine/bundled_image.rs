//! Offline generation of built-in executable evidence from checked, authored source.

#[cfg(all(test, feature = "stdlib"))]
mod candidate;
pub(super) mod compact;
mod map;

use crate::{
    CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        source_bindings::check_bindings,
        source_providers::{binding_error, bundled_bindings, provider_projection_error},
    },
    error::EmbeddingError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::executable::ExecutableModule, native_import::foundation::FoundationNative,
};
use kagari_runtime::native::{
    bundled::{Binding, Target},
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::NativeInstallation,
};
use kagari_sema::{compile_input::provider::project_provider_modules, db::SemanticDb};
use kagari_source::source_database::SourceSnapshot;
use std::{fmt::Debug, sync::Arc};

/// Source-free Compact image and the selector map for its exact executable.
#[doc(hidden)]
pub struct CompactImage {
    pub stem: &'static str,
    pub bytes: Vec<u8>,
    pub map: String,
}

/// Build the bundled provider pairs offline from their authored sources.
#[doc(hidden)]
pub fn generate_compact(
    core_only: bool,
    cancel: &CancellationToken,
) -> CompileResult<Vec<CompactImage>> {
    compact::generate(core_only, cancel)
}

struct SealedProviders {
    evidence: Arc<[ExecutableModule]>,
    targets: Vec<(Target, DefinitionId)>,
}

fn seal_image_providers<'a>(
    analysis: &mut SemanticDb,
    source: &SourceSnapshot,
    owners: impl IntoIterator<Item = &'a ModuleIdentity>,
    adapters: Vec<(ModuleIdentity, Vec<Binding>)>,

    cancel: &CancellationToken,
) -> CompileResult<SealedProviders> {
    let captured_file = |owner: &ModuleIdentity| {
        source.module(owner).ok_or_else(|| EmbeddingError::Source {
            message: format!("missing built-in image source owner: {owner}"),
        })
    };
    let mut declarations = Vec::new();
    for (owner, _) in &adapters {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let file = captured_file(owner)?;
        declarations
            .push(ModuleDecl::from_source(owner.clone(), file.text()).map_err(source_error)?);
    }
    let selectors = adapters
        .iter()
        .flat_map(|(_, entries)| entries.iter().map(|entry| entry.target.clone()))
        .collect::<Vec<_>>();
    let bindings = declarations
        .iter()
        .zip(adapters)
        .map(|(decl, (_, entries))| bundled_bindings(decl, entries))
        .collect::<CompileResult<Vec<_>>>()?;
    let (signatures, checked) =
        check_bindings(analysis, source.clone(), bindings, cancel).map_err(binding_error)?;
    let mut files = Vec::new();
    for owner in owners {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        files.push(captured_file(owner)?.id());
    }
    let modules =
        project_provider_modules(&signatures, files, cancel).map_err(provider_projection_error)?;
    let runtime = |error| EmbeddingError::Registration { error };
    let catalog = DeclarationCatalog::from_checked_source(
        modules.into_iter().map(|module| CheckedSourceModule {
            identity: module.identity,
            types: module.types,
            traits: module.traits,
            implementations: module.implementations,
            native_signatures: module
                .native_signatures
                .into_iter()
                .filter(|(id, _)| FoundationNative::for_id(id).is_none())
                .collect(),
        }),
        cancel,
    )
    .map_err(runtime)?;
    // The checker returns one result per submitted selector, in submission order.
    if selectors.len() != checked.len() {
        return Err(source_error("incomplete checked image selector inventory"));
    }
    let mut targets = Vec::with_capacity(selectors.len());
    let configured = checked
        .into_iter()
        .zip(selectors)
        .map(|(binding, selector)| {
            let binding = binding.configure(&catalog, cancel).map_err(binding_error)?;

            targets.push((selector, binding.declaration.declaration.clone()));
            Ok((binding.declaration, binding.preparation))
        })
        .collect::<CompileResult<Vec<_>>>()?;
    let evidence = NativeInstallation::prepare_core_image_evidence(catalog, configured, cancel)
        .map_err(runtime)?;
    Ok(SealedProviders { evidence, targets })
}

fn source_error(error: impl Debug) -> EmbeddingError {
    EmbeddingError::Source {
        message: format!("built-in image: {error:?}"),
    }
}
