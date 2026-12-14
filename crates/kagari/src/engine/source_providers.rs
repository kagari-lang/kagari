//! Acquire and pin authored provider sources separately from Rust implementations.

use crate::{
    CompileResult,
    engine::{source::analysis_error, source_bindings::BindingError},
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
use kagari_exec::declarations::{
    executable::ExecutableModule,
    wire::{declarations::TypeDeclarationRecord, native::NativeDeclarationRecord},
};
use kagari_sema::{
    analysis::error::AnalysisError, compile_input::program::SourceInputError,
    program::CheckedProgram,
};
use kagari_source::{
    package::PackageEnvironment, source::SourceFile, source_database::SourceSnapshot,
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt::Debug,
    sync::Arc,
};

mod compact;
#[cfg(feature = "std-modules")]
mod standard;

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
    bundled: InstalledBundle,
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
    bundled: InstalledBundle,
    evidence: Arc<[ExecutableModule]>,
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
        evidence: Vec<ExecutableModule>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        self.merge(source, evidence, self.bundled.clone(), cancel)
    }

    pub(super) fn install(
        &self,
        source: SourceSnapshot,
        evidence: Vec<ExecutableModule>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        let mut bundle = self.bundled.clone();
        for package in source.package_ids() {
            if !bundle.owners.insert(package.clone())
                || bundle
                    .aliases
                    .insert(package.as_str().to_owned(), package.clone())
                    .is_some()
            {
                return Err(EmbeddingError::Source {
                    message: format!("duplicate provider package {package}"),
                });
            }
        }
        self.merge(source, evidence, bundle, cancel)
    }

    /// Export the frozen documents reached through host-facing aliases.
    /// Foundation definitions are supplied by the tooling itself.
    pub(super) fn declarations(&self) -> impl Iterator<Item = &Arc<SourceFile>> {
        let packages = self.bundled.aliases.values().collect::<BTreeSet<_>>();
        self.files
            .values()
            .filter(move |file| packages.contains(file.module_identity().package()))
    }

    pub(super) fn package_environment(&self) -> &PackageEnvironment {
        &self.packages
    }

    fn merge(
        &self,
        source: SourceSnapshot,
        mut evidence: Vec<ExecutableModule>,
        bundled: InstalledBundle,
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
            bundled,
        };
        Self::new(capture, evidence.into(), cancel).map(Arc::new)
    }

    fn new(
        capture: ProviderCapture,
        evidence: Arc<[ExecutableModule]>,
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
        let mut pending = roots.iter().chain(&bundled.owners).collect::<Vec<_>>();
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
        };
        providers.fingerprint = fingerprint(&providers, cancel)?;
        Ok(providers)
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
    ) -> CompileResult<CapturedBundle<'_>> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let bundle = &self.bundled;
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
        Ok(CapturedBundle { documents, bundle })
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
        self.bundled.owners.contains(package)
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
        for file in source
            .files()
            .filter(|file| selected.contains(file.module_identity().package()))
        {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let identity = file.module_identity();
            if !matched.insert(identity)
                || self.files.get(identity).is_none_or(|expected| {
                    expected.text() != file.text()
                        || (self.is_bundled(identity.package()) && expected.name() != file.name())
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
        CheckedCompilation::from_exact_provider_evidence(program, evidence, cancel)
            .map(|checked| checked.with_bundled_platform(&self.bundled.owners))
    }
}

fn fingerprint(providers: &SourceProviders, cancel: &CancellationToken) -> CompileResult<[u8; 32]> {
    let mut hasher = Hasher::new_derive_key("kagari compact provider capture v1");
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
            Some((
                &providers.bundled.owners,
                &providers.bundled.aliases,
                &providers.bundled.prelude,
            )),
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
