//! Offline generation of built-in executable evidence from checked, authored source.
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
use kagari_bytecode::artifact::KbcArtifact;
use kagari_common::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_to_mir},
};
use kagari_contract::native_import::foundation::FoundationNative;
use kagari_core_source::{include_foundation, packaged_modules};
use kagari_hir::{analysis::AnalysisDatabase, compile_input::provider::project_provider_modules};
use kagari_runtime::native::{
    bundled::{Target, core_bindings},
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::NativeInstallation,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{callable::CallableImplementation, declaration::executable::ExecutableModule};
use std::{fmt::Debug, sync::Arc};

pub struct CoreImageSource {
    pub artifact: KbcArtifact,
    pub selectors: Vec<(ModuleIdentity, Vec<Target>)>,
    pub evidence: Arc<[ExecutableModule]>,
}

/// Generate a fresh image even when the embedded image predates the current sources.
pub fn compile_core(cancel: &CancellationToken) -> CompileResult<CoreImageSource> {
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
    let declarations = adapters
        .iter()
        .map(|(owner, bindings)| {
            let file = source
                .module(owner)
                .expect("bundled adapter owner in source capture");
            selectors.push((
                owner.clone(),
                bindings
                    .iter()
                    .map(|binding| binding.target.clone())
                    .collect(),
            ));
            ModuleDecl::from_source(owner.clone(), file.text()).map_err(source_error)
        })
        .collect::<CompileResult<Vec<_>>>()?;
    let bindings = declarations
        .iter()
        .zip(adapters)
        .map(|(decl, (_, entries))| bundled_bindings(decl, entries))
        .collect::<CompileResult<Vec<_>>>()?;
    let mut analysis = AnalysisDatabase::default();
    let (signatures, checked) =
        check_bindings(&mut analysis, source.clone(), bindings, cancel).map_err(binding_error)?;
    let modules = project_provider_modules(
        &signatures,
        packaged_modules().iter().map(|file| file.id()),
        cancel,
    )
    .map_err(provider_projection_error)?;
    let runtime = |error| EmbeddingError::Registration { error };
    let catalog = DeclarationCatalog::from_checked_source(
        modules.into_iter().map(|module| CheckedSourceModule {
            identity: module.identity,
            types: module.types,
            traits: module.traits,
            implementations: module.implementations,
            native_signatures: module.native_signatures.into_iter().filter(|function| {
                !matches!(&function.implementation, CallableImplementation::Native(id) if FoundationNative::for_id(id).is_some())
            }).collect(),
        }),
        cancel,
    ).map_err(runtime)?;
    let configured = checked
        .into_iter()
        .map(|binding| {
            let binding = binding.configure(&catalog, cancel).map_err(binding_error)?;
            Ok((binding.declaration, binding.preparation))
        })
        .collect::<CompileResult<Vec<_>>>()?;
    let evidence = NativeInstallation::prepare_core_image_evidence(catalog, configured, cancel)
        .map_err(runtime)?;
    let snapshot = analysis.snapshot(source, cancel).map_err(source_error)?;
    let checked = snapshot.check_program(root, cancel).map_err(source_error)?;
    let compilation = CheckedCompilation::from_core_image_source(&checked, &evidence, cancel)
        .map_err(source_error)?;
    let mir = lower_program_to_mir(&compilation, &Default::default()).map_err(source_error)?;
    let bytecode = lower_program_to_bytecode(&mir, cancel).map_err(source_error)?;
    let artifact =
        KbcArtifact::from_verified(bytecode, Default::default(), cancel).map_err(source_error)?;
    Ok(CoreImageSource {
        artifact,
        selectors,
        evidence,
    })
}

fn source_error(error: impl Debug) -> EmbeddingError {
    EmbeddingError::Source {
        message: format!("built-in image: {error:?}"),
    }
}
