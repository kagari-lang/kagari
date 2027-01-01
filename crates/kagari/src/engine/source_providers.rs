//! Acquire and pin authored provider sources separately from Rust implementations.

use crate::{
    CompileResult,
    engine::{
        source::{analysis_error, assembly_error},
        source_bindings::BindingError,
    },
    error::EmbeddingError,
    module::{
        HostContract,
        fingerprint::{write_demands, write_module},
    },
};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identifier::is_package_alias,
    identity::{ModuleIdentity, PackageId},
};
use kagari_compiler::source::{
    admission::{AdmissionError, CheckedCompilation},
    unit::receiving::Receiver,
};
use kagari_core_source::LIBRARY as FOUNDATION;
use kagari_exec::{
    canonical,
    declarations::{collection::CollectionDemand, executable::ExecutableModule},
};
use kagari_hir::host_declarations::Evidence;
use kagari_package::identity::PackageFamily;
use kagari_sema::{
    analysis::error::AnalysisError, compile_input::program::SourceInputError, db::ProjectView,
    program::CheckedProgram,
};
use kagari_source::{
    package::PackageEnvironment, source::SourceFile, source_database::SourceSnapshot,
};
#[cfg(feature = "std-modules")]
use kagari_stdlib::selection::Selection;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt::Debug,
    num::NonZeroUsize,
    sync::Arc,
};

mod compact;
#[cfg(feature = "std-modules")]
mod standard;

#[derive(Debug, Clone)]
pub(super) struct InstalledBundle {
    owners: BTreeSet<PackageId>,
    #[cfg(feature = "std-modules")]
    pub(super) selection: Selection,
    // Rendered Host declarations are semantic inputs without authored source sites.
    generated: BTreeSet<ModuleIdentity>,
    pub(super) aliases: BTreeMap<String, PackageId>,
    pub(super) scoped: BTreeMap<PackageId, BTreeMap<String, PackageId>>,
    // Explicit aliases only apply to the selected root. Both binding paths
    // retain policy even when the declaration has no visible fields.
    pub(super) explicit: BTreeMap<String, PackageId>,
    pub(super) contracts: BTreeSet<[u8; 32]>,
    // Freeze the underlying installation before adding explicit Host inputs.
    platform: Option<[u8; 32]>,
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
#[derive(Debug, Clone)]
pub(super) struct SourceProviders {
    packages: PackageEnvironment,
    roots: BTreeSet<PackageId>,
    provider_packages: BTreeSet<PackageId>,
    files: BTreeMap<ModuleIdentity, Arc<SourceFile>>,
    standalone: bool,
    bundled: InstalledBundle,
    evidence: Arc<[ExecutableModule]>,
    demands: Arc<[CollectionDemand]>,
    fingerprint: [u8; 32],
}

impl SourceProviders {
    pub(super) fn with_imports(
        mut self: Arc<Self>,
        imports: Vec<(PackageFamily, String, String)>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        if imports.is_empty() {
            return Ok(self);
        }
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let providers = Arc::make_mut(&mut self);
        let bundle = &mut providers.bundled;
        for (family, alias, provider) in imports {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let target = bundle
                .aliases
                .get(&provider)
                .ok_or_else(|| EmbeddingError::Source {
                    message: format!("unknown installed provider {provider:?}"),
                })?;
            if !is_package_alias(&alias)
                || FOUNDATION.aliases().contains_key(&alias)
                || bundle
                    .scoped
                    .entry(family.package_id())
                    .or_default()
                    .insert(alias.clone(), target.clone())
                    .is_some()
            {
                return Err(EmbeddingError::Source {
                    message: format!(
                        "invalid or conflicting provider alias {alias:?} for {}",
                        family.name()
                    ),
                });
            }
        }
        providers.fingerprint = fingerprint(providers, cancel)?;
        Ok(self)
    }

    pub(super) fn extend(
        &self,
        source: SourceSnapshot,
        evidence: Vec<ExecutableModule>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        let mut bundle = self.bundled.clone();
        bundle.platform = None;
        self.merge(source, evidence, bundle, self.demands.clone(), cancel)
    }

    pub(super) fn install(
        &self,
        source: SourceSnapshot,
        evidence: Vec<ExecutableModule>,
        demands: Vec<CollectionDemand>,
        contract: Option<&HostContract>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        let mut bundle = self.bundled.clone();
        if let Some(contract) = contract {
            bundle.contracts.insert(contract.fingerprint());
        }
        bundle
            .generated
            .extend(source.files().map(|file| file.module_identity().clone()));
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
        self.merge(source, evidence, bundle, demands.into(), cancel)
    }

    pub(super) fn bind(
        &self,
        alias: &str,
        contract: &HostContract,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let mut bundle = self.bundled.clone();
        if !is_package_alias(alias)
            || bundle.aliases.contains_key(alias)
            || FOUNDATION.aliases().contains_key(alias)
            || bundle.explicit.contains_key(alias)
        {
            return Err(EmbeddingError::Source {
                message: format!("invalid or conflicting Host contract alias {alias:?}"),
            });
        }
        let mut packages = contract.packages();
        let first = packages.next();
        let selected = if packages.next().is_none() {
            first
        } else {
            contract.packages().find(|owner| owner.as_str() == alias)
        }
        .ok_or_else(|| EmbeddingError::Source {
            message: format!("Host contract must identify one package for alias {alias:?}"),
        })?;
        let (source, evidence, mut demands) = contract.project(cancel).map_err(|error| {
            if cancel.check().is_err() {
                EmbeddingError::Cancelled
            } else {
                EmbeddingError::Source {
                    message: format!("invalid Host contract {alias}: {error}"),
                }
            }
        })?;
        for package in source.package_ids() {
            if self.owns_package(&package) || !bundle.owners.insert(package.clone()) {
                return Err(EmbeddingError::Source {
                    message: format!("duplicate Host provider package {package}"),
                });
            }
        }
        bundle
            .generated
            .extend(source.files().map(|file| file.module_identity().clone()));
        bundle.platform.get_or_insert(self.fingerprint);
        bundle.explicit.insert(alias.into(), selected.clone());
        bundle.contracts.insert(contract.fingerprint());
        demands.extend(self.demands.iter().cloned());
        demands.sort_by(|a, b| (&a.owner, &a.field).cmp(&(&b.owner, &b.field)));
        self.merge(source, evidence, bundle, demands.into(), cancel)
    }

    pub(super) fn unit_platform(&self) -> [u8; 32] {
        self.bundled.platform.unwrap_or(self.fingerprint)
    }

    pub(super) fn library_defaults(&self) -> &InstalledBundle {
        &self.bundled
    }

    pub(super) fn host_declarations(
        &self,
        cancel: &CancellationToken,
    ) -> CompileResult<BTreeMap<ModuleIdentity, Evidence>> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if self.bundled.generated.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut assembly = SourceSnapshot::default()
            .with_packages(self.packages.clone())
            .assembly();
        assembly.add_common_aliases(&FOUNDATION.aliases());
        let prepared = assembly.finish(cancel).map_err(assembly_error)?;
        self.bundled
            .generated
            .iter()
            .map(|owner| {
                let source = &self.files[owner];
                let evidence = Evidence::capture(source, prepared.packages(), cancel)
                    .map_err(|_| EmbeddingError::Cancelled)?;
                Ok((owner.clone(), evidence))
            })
            .collect()
    }

    /// Only custom providers have generated source documents.
    pub(super) fn declarations(&self) -> impl Iterator<Item = &Arc<SourceFile>> {
        self.bundled
            .generated
            .iter()
            .map(|owner| &self.files[owner])
    }

    pub(super) fn package_environment(&self) -> &PackageEnvironment {
        &self.packages
    }

    fn merge(
        &self,
        source: SourceSnapshot,
        mut evidence: Vec<ExecutableModule>,
        bundled: InstalledBundle,
        demands: Arc<[CollectionDemand]>,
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

        // Only the merged environment contains both the generated provider
        // and Std. Do not grant a dependency to a script-owned record or change
        // the captured scope of a previously installed package.
        for demand in demands.iter() {
            let owner = demand.owner.module().package();
            if !self.is_bundled(owner)
                && bundled.owners.contains(owner)
                && let Some(scope) = scopes.get_mut(owner)
            {
                let (alias, _) = demand.path().split_once("::").expect("registered path");
                let target = demand.provider().package();
                if bundled.aliases.get(alias) != Some(target)
                    || scope
                        .dependency_aliases
                        .insert(alias.into(), target.clone())
                        .is_some_and(|prior| prior != *target)
                {
                    return Err(EmbeddingError::Source {
                        message: format!("conflicting collection provider for {demand}"),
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
        Self::new(capture, evidence.into(), demands, cancel).map(Arc::new)
    }

    fn new(
        capture: ProviderCapture,
        evidence: Arc<[ExecutableModule]>,
        demands: Arc<[CollectionDemand]>,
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
            demands,
        };
        providers.fingerprint = fingerprint(&providers, cancel)?;
        Ok(providers)
    }

    pub(super) fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    pub(super) fn is_generated(&self, module: &ModuleIdentity) -> bool {
        self.bundled.generated.contains(module)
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
        &self,
        source: &SourceSnapshot,
        strict: bool,
        cancel: &CancellationToken,
    ) -> CompileResult<Vec<Arc<SourceFile>>> {
        let selected = self.select(source, cancel)?;
        self.check_documents(
            source,
            &selected,
            |owner| self.is_bundled(owner) || (self.standalone && !strict),
            cancel,
        )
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

    pub(super) fn receiver<'a>(&'a self, view: &'a ProjectView) -> Receiver<'a> {
        Receiver::new(view, &self.evidence)
    }

    pub(super) fn admit<'a>(
        &'a self,
        program: &'a CheckedProgram,
        jobs: NonZeroUsize,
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
        CheckedCompilation::from_exact_provider_evidence_with_jobs(program, evidence, jobs, cancel)
            .and_then(|checked| {
                checked
                    .with_bundled_platform(&self.bundled.owners)
                    .with_collection_demands(&self.demands, cancel)
            })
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
    canonical::write(
        &mut hasher,
        &(
            providers.standalone,
            &providers.roots,
            Some((
                &providers.bundled.owners,
                &providers.bundled.aliases,
                &providers.bundled.explicit,
                &providers.bundled.scoped,
                &providers.bundled.contracts,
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
        canonical::write(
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
        canonical::write(&mut hasher, &(module, text.len())).map_err(|e| error(&e))?;
        for chunk in text.chunks(64 * 1024) {
            check()?;
            hasher.update(chunk);
        }
    }
    for module in providers.evidence.iter() {
        write_module(&mut hasher, module, None, cancel)?;
    }
    write_demands(&mut hasher, &providers.demands, cancel)?;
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
