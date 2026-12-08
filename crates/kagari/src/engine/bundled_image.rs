//! Offline generation of built-in executable evidence from checked, authored source.

#[cfg(all(test, feature = "stdlib"))]
mod candidate;
pub(super) mod compact;
mod map;

use crate::{
    CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        source::assembly_error,
        source_bindings::check_bindings,
        source_providers::{binding_error, bundled_bindings, provider_projection_error},
    },
    error::EmbeddingError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::{include_foundation, packaged_modules};
use kagari_exec::{
    declarations::executable::ExecutableModule, native_import::foundation::FoundationNative,
};
use kagari_mir::program::VerifiedMirProgram;
use kagari_runtime::native::{
    bundled::{Binding, Target, core_bindings},
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::NativeInstallation,
};
use kagari_sema::{compile_input::provider::project_provider_modules, db::SemanticDb};
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};
use std::{fmt::Debug, sync::Arc};

/// Source-free Compact image and the selector map for its exact executable.
#[doc(hidden)]
pub struct CompactImage {
    pub stem: &'static str,
    pub bytes: Vec<u8>,
    pub map: String,
}

/// Build the CP3 staging pairs offline. Does not read or write installed images.
#[doc(hidden)]
pub fn generate_compact(
    core_only: bool,
    cancel: &CancellationToken,
) -> CompileResult<Vec<CompactImage>> {
    compact::generate(core_only, cancel)
}

pub struct CoreImageSource {
    pub artifact: KbcArtifact,
    pub selectors: Vec<(ModuleIdentity, Vec<Target>)>,
    pub evidence: Arc<[ExecutableModule]>,
}

/// Generate a fresh image even when the embedded image predates the current sources.
pub fn compile_core(cancel: &CancellationToken) -> CompileResult<CoreImageSource> {
    let core = prepare_core(cancel)?;
    let bytecode = lower_program_to_bytecode(&core.mir, cancel).map_err(source_error)?;
    let artifact =
        KbcArtifact::from_verified(bytecode, Default::default(), cancel).map_err(source_error)?;
    Ok(CoreImageSource {
        artifact,
        selectors: core.selectors,
        evidence: core.evidence,
    })
}

struct PreparedCore {
    mir: VerifiedMirProgram,
    selectors: Vec<(ModuleIdentity, Vec<Target>)>,
    evidence: Arc<[ExecutableModule]>,
}

fn prepare_core(cancel: &CancellationToken) -> CompileResult<PreparedCore> {
    let mut database = SourceDatabase::default();
    let root = database.set(
        "memory://core-image.kgr",
        "use core::num as _;\nuse alloc::string as _;\nfn main() {}\n".into(),
        SourceLayer::Base,
    )?;
    let source = database.snapshot();
    let source = include_foundation(source, cancel).map_err(assembly_error)?;
    let adapters = core_bindings().collect::<Vec<_>>();
    let mut selectors = Vec::new();
    for (owner, bindings) in &adapters {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        selectors.push((
            owner.clone(),
            bindings
                .iter()
                .map(|binding| binding.target.clone())
                .collect(),
        ));
    }
    let mut analysis = SemanticDb::default();
    let evidence = seal_image_providers(
        &mut analysis,
        &source,
        packaged_modules().iter().map(|file| file.module_identity()),
        adapters,
        cancel,
    )?
    .evidence;
    let snapshot = analysis.snapshot(source, cancel).map_err(source_error)?;
    let checked = snapshot.check_program(root, cancel).map_err(source_error)?;
    let compilation = CheckedCompilation::from_core_image_source(&checked, &evidence, cancel)
        .map_err(source_error)?;
    let mir = lower_program_with_demands(&compilation, &Default::default(), None)
        .map_err(source_error)?;
    Ok(PreparedCore {
        mir,
        selectors,
        evidence,
    })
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
