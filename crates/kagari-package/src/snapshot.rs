use crate::{
    error::PackageError,
    graph::{PackageSource, ResolvedGraph, ResolvedPackage},
    identity::{PackageSelection, hash_field},
    input::InputTree,
    modules::{ModuleDiscovery, ModuleLimits, ModuleOutline, ModuleTree, SourceInput, SourceText},
    path,
    project::ProjectOptions,
};
use blake3::Hasher;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId},
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceDatabaseError, SourceSnapshot},
};
use kagari_syntax::parser::Parse;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    iter,
    sync::Arc,
};

/// Immutable source/module capture for one exact selection.
#[derive(Debug, Clone)]
pub struct CapturedPackage {
    tree: Arc<ModuleTree>,
    test: bool,
    source_bytes: usize,
    host_fingerprint: Option<String>,
    fingerprint: String,
    dependencies: BTreeMap<String, PackageSelection>,
}

/// One Program's isolated, dependency-complete source inputs.
#[derive(Debug, Clone)]
pub struct ProgramInputs {
    root: PackageSelection,
    packages: BTreeMap<PackageSelection, Arc<CapturedPackage>>,
    /// Includes exact selections, aliases, module locations and source bytes.
    fingerprint: String,
}

/// Root-local recovery report. Only `program` authorizes complete source handoff.
#[derive(Debug, Clone)]
pub struct ProgramCapture {
    pub program: Option<ProgramInputs>,
    pub discoveries: BTreeMap<PackageSelection, Arc<ModuleDiscovery>>,
    pub errors: Vec<PackageError>,
}

impl ProgramCapture {
    /// Requires complete capture, preserving the strict compilation boundary.
    pub fn into_complete(self) -> Result<ProgramInputs, PackageError> {
        if let Some(program) = self.program {
            return Ok(program);
        }
        if let Some(error) = self.errors.into_iter().next() {
            return Err(error);
        }
        for discovery in self.discoveries.into_values() {
            discovery.complete_tree()?;
        }
        Err(PackageError::input("program", "incomplete source capture"))
    }
}

impl CapturedPackage {
    /// Aggregate text and origin size for sizing optional prior source reads.
    /// Saturates at the addressable size of this process.
    pub fn source_bytes(&self) -> usize {
        self.source_bytes
    }

    pub fn tree(&self) -> &ModuleTree {
        &self.tree
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn dependencies(&self) -> &BTreeMap<String, PackageSelection> {
        &self.dependencies
    }
}

impl ProgramInputs {
    /// Registers the complete captured Program and its exact package scopes atomically.
    /// Inline modules are derived by HIR from their containing file, never registered twice.
    pub fn source_snapshot(
        &self,
        sources: &mut SourceDatabase,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, PackageError> {
        self.source_snapshot_with_documents(sources, iter::empty(), cancel)
    }

    /// Rebind the exact physical files of earlier checked inputs during acquisition.
    pub fn source_snapshot_with_documents<'a>(
        &self,
        sources: &mut SourceDatabase,
        files: impl Iterator<Item = &'a Arc<SourceFile>>,
        cancel: &CancellationToken,
    ) -> Result<SourceSnapshot, PackageError> {
        cancel.check()?;
        let mut previous = BTreeMap::new();
        for file in files {
            cancel.check()?;
            previous.insert(file.module_identity(), file);
        }
        let mut scopes = BTreeMap::new();
        let mut captured = Vec::new();
        for (selection, package) in &self.packages {
            cancel.check()?;
            let id = selection.family.package_id();

            scopes.insert(
                id.clone(),
                PackageScope {
                    test: package.test,
                    dependency_aliases: package
                        .dependencies
                        .iter()
                        .map(|(alias, selection)| selection.dependency(alias))
                        .map(|edge| (edge.name, edge.target))
                        .collect(),
                    prelude: None,
                    selection_fingerprint: Some(selection.fingerprint()),
                },
            );
            for (module, location) in &package.tree.modules {
                cancel.check()?;
                let name = format!("package://{}/{}", id, module.join("/"));
                let name = format!("{name}/source.kgr");
                let file = &package.tree.files[&location.file];
                captured.push(CapturedSource {
                    key: name,
                    module: ModuleIdentity::new(id.clone(), module)
                        .map_err(|error| PackageError::input(&file.origin, error.to_string()))?,
                    text: file.text.clone(),
                    display_name: file.origin.clone(),
                });
            }
        }
        let environment = PackageEnvironment::new(scopes)
            .map_err(|error| PackageError::input("package environment", error.to_string()))?;
        sources
            .replace_with_documents(captured, environment, &previous, cancel)
            .map_err(|error| match error {
                SourceDatabaseError::CaptureCancelled => PackageError::Cancelled,
                error => PackageError::input("package sources", error.to_string()),
            })
    }

    pub fn root(&self) -> &PackageSelection {
        &self.root
    }

    /// Whether this capture includes test-only declarations in its root.
    pub fn is_test(&self) -> bool {
        self.packages[&self.root].test
    }

    pub fn packages(&self) -> &BTreeMap<PackageSelection, Arc<CapturedPackage>> {
        &self.packages
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Reject reuse of an immutable selection with different catalog bytes,
    /// including files outside the reachable module tree.
    pub fn validate_host_revisions(
        &self,
        prior: &Self,
        cancel: &CancellationToken,
    ) -> Result<(), PackageError> {
        for (selection, package) in &self.packages {
            cancel.check()?;
            if let Some(fingerprint) = &package.host_fingerprint
                && let Some(old) = prior.packages.get(selection)
                && old.host_fingerprint.as_ref() != Some(fingerprint)
            {
                return Err(PackageError::input(
                    selection.family.name(),
                    "conflicting immutable host revision",
                ));
            }
        }
        Ok(())
    }

    /// Bind each physical module to its diagnostic origin, in snapshot order.
    /// These names can change independently of the portable source fingerprint.
    pub fn hash_origins(
        &self,
        hash: &mut Hasher,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for (selection, captured) in &self.packages {
            cancel.check()?;
            hash_field(hash, selection.family.package_id().as_str().as_bytes());
            let tree = captured.tree();
            hash.update(&(tree.modules.len() as u64).to_le_bytes());
            for (module, location) in &tree.modules {
                cancel.check()?;
                hash.update(&(module.len() as u64).to_le_bytes());
                for segment in module {
                    hash_field(hash, segment.as_bytes());
                }
                hash_field(hash, tree.files[&location.file].origin.as_bytes());
            }
        }
        cancel.check()
    }

    /// Project-authored packages eligible for frontend convenience import defaults.
    /// Host-supplied packages retain their own explicit scopes.
    pub fn default_import_recipients(&self) -> BTreeSet<PackageId> {
        self.packages
            .keys()
            .filter(|selection| selection.family.host_source().is_none())
            .map(|selection| selection.family.package_id())
            .collect()
    }
}

impl ResolvedGraph {
    /// Captures only this root's closure; unrelated members' source bodies are not read.
    /// Each physical document is read under the same selected byte limit.
    pub fn capture(
        &self,
        input: &impl SourceInput,
        root: &PackageSelection,
        limits: ModuleLimits,
        cancel: &CancellationToken,
    ) -> Result<ProgramInputs, PackageError> {
        self.capture_recovering(input, root, limits, cancel)?
            .into_complete()
    }

    /// Retains failed package discovery and continues independent closure inputs.
    /// No incomplete closure can yield `ProgramInputs`; cancellation stops capture.
    pub fn capture_recovering(
        &self,
        input: &impl SourceInput,
        root: &PackageSelection,
        limits: ModuleLimits,
        cancel: &CancellationToken,
    ) -> Result<ProgramCapture, PackageError> {
        self.capture_root(input, root, limits, false, cancel, None)
    }
}

/// A request owns the graph, provider and limits. An exact selection in
/// that graph fixes the source directory, root, aliases and Host revision.
/// Recovery keeps the same acquisition outcome even for a failed supplier.
#[derive(Clone)]
struct Discovery {
    report: Arc<ModuleDiscovery>,
    package: Option<Arc<CapturedPackage>>,
}

/// The same stable acquisition already owns the ordinary files and their
/// outlines. Walk them again with test edges enabled, fetching new children
/// from the original reader under the same limits.
struct TestSources<'a> {
    normal: &'a ModuleDiscovery,
    input: &'a dyn SourceInput,
}

impl SourceInput for TestSources<'_> {
    fn previous_parse(&self, origin: &str) -> Option<&Parse> {
        self.input.previous_parse(origin)
    }

    fn previous_outline(&self, path: &str) -> Option<&ModuleOutline> {
        self.normal
            .outlines()
            .get(path)
            .or_else(|| self.input.previous_outline(path))
    }

    fn parsed(&self, parse: Parse) {
        self.input.parsed(parse);
    }

    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        cancel.check()?;
        match self.normal.files().get(path) {
            Some(file) => Ok(Some(file.clone())),
            None => self.input.read(path, max_bytes, cancel),
        }
    }
}

impl Discovery {
    fn load(
        package: &ResolvedPackage,
        input: &impl SourceInput,
        limits: ModuleLimits,
        test: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        let (discovery, directory) = match &package.source {
            PackageSource::Local { directory } => (
                if test {
                    ModuleDiscovery::load_authored(input, &package.manifest.root, limits, cancel)?
                } else {
                    ModuleDiscovery::load(input, &package.manifest.root, limits, cancel)?
                },
                directory.as_str(),
            ),
            PackageSource::Host(host) => (
                ModuleDiscovery::load(&host.sources, &package.manifest.root, limits, cancel)?,
                "",
            ),
        };
        let captured = if let Ok(tree) = discovery.complete_tree() {
            let mut content = Hasher::new_derive_key(if test {
                "kagari test package source snapshot v1"
            } else {
                "kagari package source snapshot v1"
            });
            hash_field(
                &mut content,
                path::relative(directory, &package.manifest.root).as_bytes(),
            );
            let mut source_bytes = 0usize;
            for (file, source) in &tree.files {
                source_bytes = source_bytes
                    .saturating_add(source.text.len())
                    .saturating_add(source.origin.len());
                cancel.check()?;
                hash_field(&mut content, path::relative(directory, file).as_bytes());
                content.update(&(source.text.len() as u64).to_le_bytes());
                for chunk in source.text.as_bytes().chunks(64 * 1024) {
                    cancel.check()?;
                    content.update(chunk);
                }
            }
            Some(Arc::new(CapturedPackage {
                tree: Arc::clone(tree),
                test,
                source_bytes,
                host_fingerprint: match &package.source {
                    PackageSource::Host(host) => Some(host.fingerprint().to_owned()),
                    PackageSource::Local { .. } => None,
                },
                fingerprint: content.finalize().to_hex().to_string(),
                dependencies: package.dependencies.clone(),
            }))
        } else {
            None
        };
        Ok(Self {
            report: Arc::new(discovery),
            package: captured,
        })
    }
}

impl ResolvedGraph {
    pub(crate) fn capture_selected(
        &self,
        input: &impl InputTree,
        members: impl ExactSizeIterator<Item = String>,
        options: &ProjectOptions,
        mut tests: Option<&mut BTreeMap<String, ProgramCapture>>,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<String, ProgramCapture>, PackageError> {
        let mut shared = ((members.len() > 1 || tests.is_some()) && input.stable_during_capture())
            .then(BTreeMap::new);
        let limits = options.module_limits;
        let test = options.test && tests.is_none();
        let mut roots = BTreeMap::new();
        for member in members {
            let root = &self.members()[&member];
            let result = self.capture_root(input, root, limits, test, cancel, shared.as_mut())?;
            if let Some(tests) = &mut tests {
                let variant =
                    self.capture_root(input, root, limits, true, cancel, shared.as_mut())?;
                tests.insert(member.clone(), variant);
            }
            roots.insert(member, result);
        }
        Ok(roots)
    }

    fn capture_root<'a>(
        &'a self,
        input: &impl SourceInput,
        root: &PackageSelection,
        limits: ModuleLimits,
        test: bool,
        cancel: &CancellationToken,
        mut shared: Option<&mut BTreeMap<&'a PackageSelection, Discovery>>,
    ) -> Result<ProgramCapture, PackageError> {
        let mut discoveries = BTreeMap::new();
        let mut errors = Vec::new();
        let mut packages = BTreeMap::new();
        let mut hash = Hasher::new_derive_key("kagari program source input v1");
        root.hash_into(&mut hash);
        let mut physical = BTreeMap::new();
        for selection in self.closure(root, cancel)? {
            cancel.check()?;
            let package = &self.packages[&selection];
            // A selected test root occurs once. Only Normal discoveries
            // can be shared with other roots in this request.
            let root_tests = test && &selection == root;
            let found = match shared.as_deref_mut() {
                Some(table) if root_tests => match table.get(&selection) {
                    Some(normal) => Discovery::load(
                        package,
                        &TestSources {
                            normal: &normal.report,
                            input,
                        },
                        limits,
                        true,
                        cancel,
                    )?,
                    None => Discovery::load(package, input, limits, true, cancel)?,
                },
                Some(table) => match table.entry(package.selection()) {
                    Entry::Occupied(entry) => entry.get().clone(),
                    Entry::Vacant(entry) => entry
                        .insert(Discovery::load(package, input, limits, false, cancel)?)
                        .clone(),
                },
                None => Discovery::load(package, input, limits, root_tests, cancel)?,
            };
            discoveries.insert(selection.clone(), found.report);
            let Some(captured) = found.package else {
                continue;
            };
            // Physical collisions are meaningful only within this closure.
            if matches!(package.source, PackageSource::Local { .. }) {
                for source in captured.tree.files.values() {
                    cancel.check()?;
                    if let Some(previous) =
                        physical.insert(source.key.clone(), selection.family.name().to_owned())
                    {
                        errors.push(PackageError::input(
                            &source.origin,
                            format!(
                                "physical source shared by packages {previous} and {}",
                                selection.family.name()
                            ),
                        ));
                    }
                }
            }
            selection.hash_into(&mut hash);
            hash_field(&mut hash, captured.fingerprint.as_bytes());
            hash.update(&(captured.dependencies.len() as u64).to_le_bytes());
            for (alias, dependency) in &captured.dependencies {
                hash_field(&mut hash, alias.as_bytes());
                dependency.hash_into(&mut hash);
            }
            packages.insert(selection, captured);
        }
        cancel.check()?;
        let complete = errors.is_empty() && discoveries.len() == packages.len();
        Ok(ProgramCapture {
            program: complete.then(|| ProgramInputs {
                root: root.clone(),
                packages,
                fingerprint: hash.finalize().to_hex().to_string(),
            }),
            discoveries,
            errors,
        })
    }
}
