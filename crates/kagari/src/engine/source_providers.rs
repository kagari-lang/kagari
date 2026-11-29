//! Acquire and pin authored provider sources separately from Rust implementations.

use crate::{
    CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        builder::KagariEngineBuilder,
        source::inputs::{SourceTextBudget, copy_source_text},
        source_bindings::{BindingError, NativeBindings, check_bindings},
    },
    error::EmbeddingError,
};
use bincode::serialize_into;
use blake3::Hasher;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity, PackageId, metadata::DefinitionMetadata, scoped::DefinitionReferences,
    },
};
use kagari_compiler::source::core_library;
use kagari_hir::{
    analysis::{AnalysisDatabase, core_source::packaged_modules},
    compile_input::{
        program::{AdmissionError, CheckedCompilation},
        provider::project_provider_modules,
    },
    program::CheckedProgram,
};
use kagari_package::snapshot::ProgramInputs;
use kagari_runtime::native::{
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::{NativeInstallation, source::HostRegistrations},
};
use kagari_source::{
    package::PackageEnvironment,
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use kagari_types::declaration::{
    executable::ExecutableModule,
    wire::{
        declarations::TypeDeclarationRecord, native::NativeDeclarationRecord,
        path::PathDeclarationRecord,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    iter,
    sync::Arc,
};

impl KagariEngineBuilder {
    /// Check a manifest-free provider closure and prepare its Rust adapters once.
    ///
    /// Supply one package scope for every document's package, including dependencies
    /// with no outgoing edges. Scripts select providers through their own snapshot's
    /// package graph; installing a provider does not introduce a global import name.
    pub fn install_source_providers(
        &mut self,
        declarations: &[ModuleDecl],
        packages: PackageEnvironment,
        bindings: Vec<NativeBindings<'_>>,
        host: HostRegistrations,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        self.check_source_provider_mode()?;
        let mut database = self.provider_database()?;
        let mut budget = SourceTextBudget::default();
        for declaration in declarations {
            budget.add_document(declaration.text().len())?;
        }
        let documents = declarations
            .iter()
            .enumerate()
            .map(|(index, declaration)| {
                let identity = declaration.identity();
                if packages.scope(&identity.package).is_none() {
                    return Err(EmbeddingError::Source {
                        message: format!("missing provider package scope for {identity}"),
                    });
                }
                Ok(CapturedSource {
                    key: format!("provider://document/{index}"),
                    display_name: format!("{identity}.kgr"),
                    module: identity.clone(),
                    text: copy_source_text(declaration.text(), cancel)?,
                })
            })
            .collect::<CompileResult<Vec<_>>>()?;
        let source = database.replace_captured(documents, packages, cancel)?;
        let roots = source
            .files()
            .map(|file| file.module_identity().package.clone())
            .collect();
        self.seal_source_providers(
            database.root(),
            ProviderCapture {
                source,
                roots,
                standalone: true,
            },
            bindings,
            host,
            cancel,
        )
    }

    /// Prepare providers from one strictly resolved package closure.
    ///
    /// `bindings` must borrow text that matches the selected package documents exactly.
    /// Compilation of another strict project must select those same provider inputs
    /// through its own capture; the engine never injects or replaces a manifest source.
    pub fn install_package_providers(
        &mut self,
        inputs: &ProgramInputs,
        bindings: Vec<NativeBindings<'_>>,
        host: HostRegistrations,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        self.check_source_provider_mode()?;
        let mut database = self.provider_database()?;
        let source = inputs.source_snapshot(&mut database, cancel)?;
        let roots = bindings
            .iter()
            .map(|binding| binding.declaration().identity().package.clone())
            .chain(iter::once(inputs.root().family.package_id()))
            .collect();
        self.seal_source_providers(
            database.root(),
            ProviderCapture {
                source,
                roots,
                standalone: false,
            },
            bindings,
            host,
            cancel,
        )
    }

    fn provider_database(&self) -> CompileResult<SourceDatabase> {
        match &self.source_root {
            Some(root) => Ok(SourceDatabase::new(root)?),
            None => Ok(SourceDatabase::default()),
        }
    }

    fn check_source_provider_mode(&self) -> CompileResult<()> {
        if self.source_providers.is_some()
            || !self.modules.is_empty()
            || !self.imports.modules.is_empty()
        {
            return Err(EmbeddingError::Source { message: "source providers require one batch without structured registrations or module import overrides".into() });
        }
        Ok(())
    }

    fn seal_source_providers(
        &mut self,
        source_root: &str,
        capture: ProviderCapture,
        bindings: Vec<NativeBindings<'_>>,
        host: HostRegistrations,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        let mut analysis = AnalysisDatabase::new(source_root)?;
        let (signatures, checked) =
            check_bindings(&mut analysis, capture.source.clone(), bindings, cancel)
                .map_err(binding_error)?;
        let owners = signatures
            .declaration_snapshot()
            .files()
            .filter(|file| capture.source.file(file.source().origin_id()).is_some())
            .map(|file| file.source().id());
        let modules =
            project_provider_modules(&signatures, owners, cancel).map_err(admission_error)?;
        let runtime = |error| EmbeddingError::Registration { error };
        let catalog = DeclarationCatalog::from_checked_source(
            modules.into_iter().map(|module| CheckedSourceModule {
                identity: module.identity,
                definitions: module.definitions,
                types: module.types,
                traits: module.traits,
                implementations: module.implementations,
                native_signatures: module.native_signatures,
            }),
            cancel,
        )
        .map_err(runtime)?;
        let core = core_library::verified().map_err(|message| EmbeddingError::Source {
            message: message.to_string(),
        })?;
        let catalog = catalog
            .with_verified_modules(
                core,
                packaged_modules().iter().map(|file| file.module_identity()),
            )
            .map_err(runtime)?;
        let configured = checked
            .into_iter()
            .map(|binding| {
                let binding = binding
                    .configure(catalog.definition_context(), &catalog, cancel)
                    .map_err(binding_error)?;
                Ok((binding.declaration, binding.preparation))
            })
            .collect::<CompileResult<Vec<_>>>()?;
        let installation =
            NativeInstallation::prepare_checked_source(&[], catalog, configured, host, cancel)
                .map_err(runtime)?;
        let providers = SourceProviders::new(capture, &installation, cancel)?;
        self.installation = installation;
        self.source_providers = Some(Arc::new(providers));
        Ok(())
    }
}

struct ProviderCapture {
    source: SourceSnapshot,
    roots: BTreeSet<PackageId>,
    standalone: bool,
}

/// Pins the selected provider closure and shares only callback-free contracts with
/// detached compiler inputs. The installation owns the dispatch registry.
#[derive(Debug)]
pub(super) struct SourceProviders {
    packages: PackageEnvironment,
    roots: BTreeSet<PackageId>,
    files: BTreeMap<ModuleIdentity, Arc<SourceFile>>,
    standalone: bool,
    evidence: Arc<[DefinitionMetadata<ExecutableModule>]>,
    fingerprint: [u8; 32],
}

impl SourceProviders {
    fn new(
        capture: ProviderCapture,
        installation: &NativeInstallation,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let ProviderCapture {
            source,
            mut roots,
            standalone,
        } = capture;
        let evidence = installation.executable_modules().clone();
        roots.extend(
            evidence
                .iter()
                .map(|module| module.records().identity.package.clone()),
        );
        Ok(Self {
            fingerprint: fingerprint(&evidence, cancel)?,
            packages: source.packages().clone(),
            roots,
            files: source
                .files()
                .map(|file| (file.module_identity().clone(), file.clone()))
                .collect(),
            standalone,
            evidence,
        })
    }

    pub(super) fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    pub(super) fn capture(
        &self,
        source: SourceSnapshot,
        strict: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        let additional = self.check(&source, self.standalone && !strict, cancel)?;
        Ok(source.include_files(additional, cancel)?)
    }

    pub(super) fn validate(
        &self,
        source: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        self.check(source, false, cancel).map(|_| ())
    }

    fn check(
        &self,
        source: &SourceSnapshot,
        allow_additions: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<Vec<Arc<SourceFile>>> {
        let present = source
            .files()
            .map(|file| &file.module_identity().package)
            .collect::<BTreeSet<_>>();
        let mut pending = self
            .roots
            .iter()
            .filter(|root| source.packages().scope(root).is_some() || present.contains(root))
            .collect::<Vec<_>>();
        let mut selected = BTreeSet::new();
        while let Some(package) = pending.pop() {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if !selected.insert(package) {
                continue;
            }
            if let Some(scope) = self.packages.scope(package) {
                if source.packages().scope(package) != Some(scope) {
                    return Err(EmbeddingError::Source {
                        message: format!(
                            "script selects a different provider package scope for {}",
                            package.0
                        ),
                    });
                }
                pending.extend(scope.dependency_aliases.values());
            }
        }
        let mut matched = BTreeSet::new();
        for file in source
            .files()
            .filter(|file| selected.contains(&file.module_identity().package))
        {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let identity = file.module_identity();
            if !matched.insert(identity)
                || self
                    .files
                    .get(identity)
                    .is_none_or(|expected| expected.text() != file.text())
            {
                return Err(binding_error(BindingError::CaptureMismatch(
                    identity.clone(),
                )));
            }
        }
        let mut additional = Vec::new();
        for (owner, file) in &self.files {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if selected.contains(&owner.package) && !matched.contains(owner) {
                if !allow_additions {
                    return Err(binding_error(BindingError::CaptureMismatch(owner.clone())));
                }
                additional.push(file.clone());
            }
        }
        Ok(additional)
    }

    pub(super) fn admit<'a>(
        &'a self,
        program: &'a CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<CheckedCompilation<'a>, AdmissionError> {
        let mut evidence = Vec::new();
        for module in program.modules() {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let owner = module.lowered.source.module_identity();
            if let Ok(index) = self
                .evidence
                .binary_search_by(|record| record.records().identity.cmp(owner))
            {
                let handle = module.definitions().lookup_module(owner).ok_or(
                    AdmissionError::InvalidModule("missing checked provider module"),
                )?;
                evidence.push((handle, &self.evidence[index]));
            }
        }
        CheckedCompilation::from_program_with_provider_evidence(program, &evidence, cancel)
    }
}

fn fingerprint(
    records: &[DefinitionMetadata<ExecutableModule>],
    cancel: &CancellationToken,
) -> CompileResult<[u8; 32]> {
    let mut hasher = Hasher::new_derive_key("kagari authored executable contracts v1");
    let error = |error: &dyn Debug| {
        if cancel.check().is_err() {
            EmbeddingError::Cancelled
        } else {
            EmbeddingError::Source {
                message: format!("cannot fingerprint checked provider contracts: {error:?}"),
            }
        }
    };
    for record in records {
        let module = record.records();
        let mut ids = BTreeSet::new();
        module
            .visit_definition_ids(
                &mut |id| {
                    ids.insert(*id);
                    Ok(())
                },
                cancel,
            )
            .map_err(|e| error(&e))?;
        let encoding = record.definitions().encode(ids).map_err(|e| error(&e))?;
        let natives = module
            .native_declarations
            .iter()
            .map(|item| NativeDeclarationRecord::encode(item, &encoding, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| error(&e))?;
        let schemas = module
            .host_schemas
            .iter()
            .map(|item| TypeDeclarationRecord::encode(item, &encoding, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| error(&e))?;
        let paths = module
            .host_paths
            .iter()
            .map(|item| PathDeclarationRecord::encode(item, &encoding, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| error(&e))?;
        serialize_into(
            &mut hasher,
            &(&module.identity, &encoding.table, natives, schemas, paths),
        )
        .map_err(|e| error(&e))?;
    }
    Ok(*hasher.finalize().as_bytes())
}

fn binding_error(error: BindingError) -> EmbeddingError {
    match error {
        BindingError::Cancelled => EmbeddingError::Cancelled,
        error => EmbeddingError::ProviderBinding(Box::new(error)),
    }
}

fn admission_error(error: AdmissionError) -> EmbeddingError {
    match error {
        AdmissionError::Cancelled => EmbeddingError::Cancelled,
        error => EmbeddingError::Source {
            message: format!("cannot project checked provider signatures: {error:?}"),
        },
    }
}
