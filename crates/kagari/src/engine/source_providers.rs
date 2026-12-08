//! Acquire and pin authored provider sources separately from Rust implementations.

#[cfg(test)]
use crate::engine::{
    builder::KagariEngineBuilder,
    source::{
        assembly_error,
        inputs::{SourceTextBudget, copy_source_text},
    },
    source_bindings::check_bindings,
};
use crate::{
    CompileResult,
    declaration_export::ModuleDecl,
    engine::{
        source::{analysis_error, is_foundation_file},
        source_bindings::{BindingError, NativeBindings},
    },
    error::EmbeddingError,
};
use bincode::serialize_into;
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity, PackageId, references::DefinitionReferences, wire::PortableDefinitionTable,
    },
};
use kagari_compiler::source::admission::{AdmissionError, CheckedCompilation};
#[cfg(test)]
use kagari_core_source::include_foundation;
use kagari_exec::declarations::{
    executable::ExecutableModule,
    wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
};
#[cfg(test)]
use kagari_package::snapshot::ProgramInputs;
#[cfg(test)]
use kagari_runtime::native::{
    catalog::{DeclarationCatalog, source::CheckedSourceModule},
    installation::{
        NativeInstallation,
        source::{HostRegistrations, NativeStorageRegistrations, SourceRegistrations},
    },
};
use kagari_sema::{
    analysis::error::AnalysisError, compile_input::program::SourceInputError,
    program::CheckedProgram,
};
#[cfg(test)]
use kagari_sema::{compile_input::provider::project_provider_modules, db::SemanticDb};
#[cfg(test)]
use kagari_source::source_database::{CapturedSource, SourceDatabase};
use kagari_source::{
    package::PackageEnvironment, source::SourceFile, source_database::SourceSnapshot,
};
#[cfg(test)]
use std::iter;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt::Debug,
    sync::Arc,
};

mod compact;
#[cfg(any(feature = "stdlib", test))]
mod standard;

use crate::engine::source_bindings::{NativeCallableContract, NativeTarget};
use kagari_runtime::native::bundled::{Binding, Target};

#[cfg(test)]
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
        self.install_provider_documents(declarations, packages, bindings, host, None, cancel)
    }

    fn install_provider_documents(
        &mut self,
        declarations: &[ModuleDecl],
        packages: PackageEnvironment,
        bindings: Vec<NativeBindings<'_>>,
        host: HostRegistrations,
        bundled: Option<InstalledBundle>,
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
                if packages.scope(identity.package()).is_none() {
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
            .map(|file| file.module_identity().package().clone())
            .collect();
        self.seal_source_providers(
            database.root(),
            ProviderCapture {
                source,
                roots,
                standalone: true,
                bundled,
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
            .map(|binding| binding.declaration().identity().package().clone())
            .chain(iter::once(inputs.root().family.package_id()))
            .collect();
        self.seal_source_providers(
            database.root(),
            ProviderCapture {
                source,
                roots,
                standalone: false,
                bundled: None,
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
        if self.source_providers.is_some() || !self.modules.is_empty() {
            return Err(EmbeddingError::Source {
                message: "source providers require one batch without execution-only registrations"
                    .into(),
            });
        }
        Ok(())
    }

    fn seal_source_providers(
        &mut self,
        source_root: &str,
        capture: ProviderCapture,
        mut bindings: Vec<NativeBindings<'_>>,
        host: HostRegistrations,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        let storage = bindings
            .iter_mut()
            .flat_map(NativeBindings::take_storage)
            .collect::<Vec<_>>();
        let mut analysis = SemanticDb::new(source_root)?;
        let source = include_foundation(capture.source.clone(), cancel).map_err(assembly_error)?;
        let (signatures, checked) =
            check_bindings(&mut analysis, source, bindings, cancel).map_err(binding_error)?;
        let owners = signatures
            .modules()
            .filter(|file| capture.source.file(file.source().origin_id()).is_some())
            .map(|file| file.source().id());
        let modules = project_provider_modules(&signatures, owners, cancel)
            .map_err(provider_projection_error)?;
        let runtime = |error| EmbeddingError::Registration { error };
        let catalog = DeclarationCatalog::from_checked_source(
            modules.into_iter().map(|module| CheckedSourceModule {
                identity: module.identity,
                types: module.types,
                traits: module.traits,
                implementations: module.implementations,
                native_signatures: module.native_signatures,
            }),
            cancel,
        )
        .map_err(runtime)?;
        let configuration_catalog = catalog.clone().with_builtin_core(cancel).map_err(runtime)?;
        let configured = checked
            .into_iter()
            .map(|binding| {
                let binding = binding
                    .configure(&configuration_catalog, cancel)
                    .map_err(binding_error)?;
                Ok((binding.declaration, binding.preparation))
            })
            .collect::<CompileResult<Vec<_>>>()?;
        let storage = NativeStorageRegistrations {
            types: storage
                .into_iter()
                .map(|(target, storage)| {
                    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                    Ok((
                        catalog.checked_type_reference(&target).map_err(runtime)?,
                        storage,
                    ))
                })
                .collect::<CompileResult<Vec<_>>>()?,
        };
        let installation = NativeInstallation::prepare_checked_source(
            &[],
            catalog,
            configured,
            SourceRegistrations { host, storage },
            cancel,
        )
        .map_err(runtime)?;
        let providers = SourceProviders::new(
            capture,
            installation.executable_modules().clone(),
            false,
            cancel,
        )?;
        self.installation = installation;
        self.source_providers = Some(Arc::new(providers));
        Ok(())
    }
}

/// Source-side selection made by the convenience SDK bundle entry point.
#[derive(Debug, Clone)]
pub(super) struct InstalledBundle {
    owners: BTreeSet<PackageId>,
    pub(super) aliases: BTreeMap<String, PackageId>,
    pub(super) prelude: Option<ModuleIdentity>,
}

pub(super) struct CapturedBundle<'a> {
    pub(super) documents: Vec<Arc<SourceFile>>,
    pub(super) bundle: &'a InstalledBundle,
}

struct ProviderCapture {
    source: SourceSnapshot,
    roots: BTreeSet<PackageId>,
    standalone: bool,
    bundled: Option<InstalledBundle>,
}

/// Pins the selected provider closure and shares only callback-free contracts with
/// detached compiler inputs. The installation owns the dispatch registry.
#[derive(Debug)]
pub(super) struct SourceProviders {
    packages: PackageEnvironment,
    roots: BTreeSet<PackageId>,
    provider_packages: BTreeSet<PackageId>,
    files: BTreeMap<ModuleIdentity, Arc<SourceFile>>,
    standalone: bool,
    bundled: Option<InstalledBundle>,
    evidence: Arc<[ExecutableModule]>,
    compact_foundation: bool,
    fingerprint: [u8; 32],
}

/// Provider package selection was checked before library defaults added any
/// scopes. Replay keeps that same selection and checks edited document bytes.
#[derive(Debug, Clone)]
pub(super) struct ProviderSelection {
    pub(super) providers: Arc<SourceProviders>,
    packages: BTreeSet<PackageId>,
}

impl ProviderSelection {
    pub(super) fn validate(
        &self,
        source: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        self.providers
            .check_documents(source, &self.packages, |_| false, cancel)
            .map(|_| ())
    }
}

impl SourceProviders {
    pub(super) fn extend(
        &self,
        source: SourceSnapshot,
        mut evidence: Vec<ExecutableModule>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        let mut scopes = self.packages.scopes().clone();
        for (owner, scope) in source.packages().scopes() {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            match scopes.entry(owner.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(scope.clone());
                }
                Entry::Occupied(entry) if entry.get() == scope => {}
                Entry::Occupied(_) => {
                    return Err(EmbeddingError::Source {
                        message: format!("conflicting provider package scope for {owner}"),
                    });
                }
            }
        }

        let mut roots = self.roots.clone();
        for file in source.files() {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let owner = file.module_identity();
            if self.is_bundled(owner.package()) || self.files.contains_key(owner) {
                return Err(EmbeddingError::Source {
                    message: format!("duplicate provider owner {owner}"),
                });
            }
            if !scopes.contains_key(owner.package()) {
                return Err(EmbeddingError::Source {
                    message: format!("missing provider package scope for {owner}"),
                });
            }
            roots.insert(owner.package().clone());
        }
        for module in &evidence {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if source.module(&module.identity).is_none() {
                return Err(EmbeddingError::Source {
                    message: format!("missing source for provider {}", module.identity),
                });
            }
        }
        evidence.extend(self.evidence.iter().cloned());
        evidence.sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
        if let Some(duplicate) = evidence
            .windows(2)
            .find(|pair| pair[0].identity == pair[1].identity)
        {
            return Err(EmbeddingError::Source {
                message: format!("duplicate provider evidence for {}", duplicate[0].identity),
            });
        }

        let packages = PackageEnvironment::from_projection(scopes).map_err(|error| {
            EmbeddingError::Source {
                message: error.to_string(),
            }
        })?;
        let source = source
            .include_files(self.files.values().cloned(), cancel)?
            .with_packages(packages);
        let capture = ProviderCapture {
            source,
            roots,
            standalone: true,
            bundled: self.bundled.clone(),
        };
        Self::new(capture, evidence.into(), true, cancel).map(Arc::new)
    }

    fn new(
        capture: ProviderCapture,
        evidence: Arc<[ExecutableModule]>,
        compact_foundation: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let ProviderCapture {
            source,
            mut roots,
            standalone,
            bundled,
        } = capture;
        roots.extend(
            evidence
                .iter()
                .map(|module| module.identity.package().clone()),
        );
        let mut provider_packages = BTreeSet::new();
        let mut pending: Vec<&PackageId> = roots.iter().collect();
        if let Some(bundle) = &bundled {
            pending.extend(bundle.owners.iter());
        }
        while let Some(package) = pending.pop() {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if !provider_packages.insert(package.clone()) {
                continue;
            }
            if let Some(scope) = source.packages().scope(package) {
                pending.extend(scope.dependency_aliases.values());
                pending.extend(scope.prelude.iter().map(|target| target.package()));
            }
        }
        let mut providers = Self {
            fingerprint: [0; 32],
            packages: source.packages().clone(),
            roots,
            provider_packages,
            files: source
                .files()
                .map(|file| (file.module_identity().clone(), file.clone()))
                .collect(),
            standalone,
            bundled,
            evidence,
            compact_foundation,
        };
        providers.fingerprint = fingerprint(&providers, cancel)?;
        Ok(providers)
    }

    pub(super) fn uses_compact_foundation(&self) -> bool {
        self.compact_foundation
    }

    pub(super) fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    pub(super) fn owns_package(&self, package: &PackageId) -> bool {
        self.provider_packages.contains(package)
    }

    pub(super) fn capture_bundle(
        &self,
        source: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<Option<CapturedBundle<'_>>> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let Some(bundle) = &self.bundled else {
            return Ok(None);
        };
        for package in &bundle.owners {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if let Some(expected) = self.packages.scope(package)
                && let Some(requested) = source.packages().scope(package)
                && requested != expected
            {
                return Err(EmbeddingError::Source {
                    message: format!(
                        "script selects a different provider package scope for {}",
                        package.as_str()
                    ),
                });
            }
        }
        let documents = self.check_documents(source, &bundle.owners, |_| true, cancel)?;
        Ok(Some(CapturedBundle { documents, bundle }))
    }

    pub(super) fn capture(
        self: &Arc<Self>,
        source: &SourceSnapshot,
        strict: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<(Vec<Arc<SourceFile>>, ProviderSelection)> {
        let selected = self.select(source, cancel)?;
        let additional = self.check_documents(
            source,
            &selected,
            |owner| self.is_bundled(owner) || (self.standalone && !strict),
            cancel,
        )?;
        Ok((
            additional,
            ProviderSelection {
                providers: self.clone(),
                packages: selected,
            },
        ))
    }

    fn is_bundled(&self, package: &PackageId) -> bool {
        self.bundled
            .as_ref()
            .is_some_and(|bundle| bundle.owners.contains(package))
    }

    fn select(
        &self,
        source: &SourceSnapshot,
        cancel: &CancellationToken,
    ) -> CompileResult<BTreeSet<PackageId>> {
        let present = source
            .files()
            .map(|file| file.module_identity().package())
            .collect::<BTreeSet<_>>();
        let mut pending = self
            .roots
            .iter()
            .filter(|root| {
                self.is_bundled(root)
                    || source.packages().scope(root).is_some()
                    || present.contains(root)
            })
            .collect::<Vec<_>>();
        let mut selected = BTreeSet::new();
        while let Some(package) = pending.pop() {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if !selected.insert(package.clone()) {
                continue;
            }
            if let Some(scope) = self.packages.scope(package) {
                let requested = source.packages().scope(package);
                if requested != Some(scope) && !(requested.is_none() && self.is_bundled(package)) {
                    return Err(EmbeddingError::Source {
                        message: format!(
                            "script selects a different provider package scope for {}",
                            package.as_str()
                        ),
                    });
                }
                pending.extend(scope.dependency_aliases.values());
                pending.extend(scope.prelude.iter().map(|target| target.package()));
            }
        }
        Ok(selected)
    }

    fn check_documents(
        &self,
        source: &SourceSnapshot,
        selected: &BTreeSet<PackageId>,
        allow_additions: impl Fn(&PackageId) -> bool,
        cancel: &CancellationToken,
    ) -> CompileResult<Vec<Arc<SourceFile>>> {
        let mut matched = BTreeSet::new();
        for file in source.files().filter(|file| {
            selected.contains(file.module_identity().package())
                && (self.compact_foundation || !is_foundation_file(file))
        }) {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let identity = file.module_identity();
            if !matched.insert(identity)
                || self.files.get(identity).is_none_or(|expected| {
                    expected.text() != file.text()
                        || (self.compact_foundation
                            && self.is_bundled(identity.package())
                            && expected.name() != file.name())
                })
            {
                return Err(binding_error(BindingError::CaptureMismatch(
                    identity.clone(),
                )));
            }
        }
        let mut additional = Vec::new();
        for (owner, file) in &self.files {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            if selected.contains(owner.package()) && !matched.contains(owner) {
                if !allow_additions(owner.package()) {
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
                .binary_search_by(|record| record.identity.cmp(owner))
            {
                evidence.push((owner, &self.evidence[index]));
            }
        }
        #[cfg(test)]
        if !self.compact_foundation {
            return CheckedCompilation::from_program_with_provider_evidence(
                program, &evidence, cancel,
            );
        }
        CheckedCompilation::from_exact_provider_evidence(program, evidence, cancel)
    }
}

fn fingerprint(providers: &SourceProviders, cancel: &CancellationToken) -> CompileResult<[u8; 32]> {
    let mut hasher = Hasher::new_derive_key(if providers.compact_foundation {
        "kagari compact provider capture v1"
    } else {
        "kagari authored provider capture v1"
    });
    let error = |error: &dyn Debug| {
        if cancel.check().is_err() {
            EmbeddingError::Cancelled
        } else {
            EmbeddingError::Source {
                message: format!("cannot fingerprint the checked provider capture: {error:?}"),
            }
        }
    };
    serialize_into(
        &mut hasher,
        &(
            providers.standalone,
            &providers.roots,
            providers
                .bundled
                .as_ref()
                .map(|bundle| (&bundle.owners, &bundle.aliases, &bundle.prelude)),
            providers.packages.scopes().len(),
            providers.files.len(),
            providers.evidence.len(),
        ),
    )
    .map_err(|e| error(&e))?;
    let check = || cancel.check().map_err(|_| EmbeddingError::Cancelled);
    for (package, scope) in providers.packages.scopes() {
        check()?;
        serialize_into(
            &mut hasher,
            &(
                package,
                &scope.dependency_aliases,
                &scope.prelude,
                scope.selection_fingerprint.map(|f| f.to_string()),
            ),
        )
        .map_err(|e| error(&e))?;
    }
    for (module, file) in &providers.files {
        check()?;
        let text = file.text().as_bytes();
        serialize_into(&mut hasher, &(module, text.len())).map_err(|e| error(&e))?;
        for chunk in text.chunks(64 * 1024) {
            check()?;
            hasher.update(chunk);
        }
    }
    for module in providers.evidence.iter() {
        let mut ids = BTreeSet::new();
        module
            .visit_definition_ids(
                &mut |id| {
                    ids.insert(id.clone());
                    Ok(())
                },
                cancel,
            )
            .map_err(|e| error(&e))?;
        let encoding = PortableDefinitionTable::encode(&ids).map_err(|e| error(&e))?;
        let natives = module
            .native_declarations
            .iter()
            .map(|item| NativeDeclarationRecord::encode(item, &encoding, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| error(&e))?;
        let storage = module
            .native_storage
            .iter()
            .map(|item| TypeDeclarationRecord::encode(item, &encoding, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| error(&e))?;
        let schemas = module
            .host_schemas
            .iter()
            .map(|item| TypeDeclarationRecord::encode(item, &encoding, cancel))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| error(&e))?;
        let mut fields = Vec::with_capacity(module.host_fields.len());
        for field in &module.host_fields {
            check()?;
            fields.push(encoding.reference(field.field()).map_err(|e| error(&e))?);
        }
        serialize_into(
            &mut hasher,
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
    }
    check()?;
    Ok(*hasher.finalize().as_bytes())
}

pub(super) fn binding_error(error: BindingError) -> EmbeddingError {
    match error {
        BindingError::Cancelled | BindingError::Analysis(AnalysisError::Cancelled) => {
            EmbeddingError::Cancelled
        }
        error => EmbeddingError::ProviderBinding(Box::new(error)),
    }
}

pub(super) fn provider_projection_error(error: SourceInputError) -> EmbeddingError {
    match error {
        SourceInputError::Cancelled => EmbeddingError::Cancelled,
        SourceInputError::Preparation(error) => analysis_error(error),
        error => EmbeddingError::Source {
            message: format!("cannot project checked provider signatures: {error:?}"),
        },
    }
}

pub(super) fn bundled_bindings(
    declaration: &ModuleDecl,
    entries: Vec<Binding>,
) -> CompileResult<NativeBindings<'_>> {
    let mut bindings = NativeBindings::new(declaration);
    for entry in entries {
        let target = match &entry.target {
            Target::Function(name) => NativeTarget::Function { name },
            Target::Method { header, method } => NativeTarget::ImplMethod { header, method },
        };
        bindings
            .bind_contract(
                target,
                move |signature, catalog| {
                    let callable_requirements = match entry.requirements {
                        Some(requirements) => requirements(signature, catalog)?,
                        None => Vec::new(),
                    };
                    Ok(NativeCallableContract {
                        host_policy: entry.host_policy,
                        callable_requirements,
                        ..Default::default()
                    })
                },
                entry.pending,
            )
            .map_err(binding_error)?;
    }
    Ok(bindings)
}
