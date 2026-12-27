//! Explicit compiler inputs. A unit carries the checked external interface
//! and the implementation needed to close demands in a different root.
//! Structural validation is followed by rechecking in the consuming session.

mod syntax;
mod wire;

use super::{
    CheckedModule,
    analysis::SourceAnalysis,
    inputs::source_error,
    standalone::{LibraryOutput, fingerprint_document, named_root},
};
use crate::{CompileResult, engine::source_providers::SourceProviders, error::EmbeddingError};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identifier::is_package_alias,
    identity::{ModuleIdentity, PackageId},
    observe,
};
use kagari_compiler::source::{
    COMPILER_FINGERPRINT,
    unit::{self, Projection, UnitError},
};
use kagari_core_source::LIBRARY as FOUNDATION;
use kagari_sema::db::{SemanticDb, supplier::CheckedSupplier};
use kagari_source::{
    package::{DependencyAliases, PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::arithmetic::OverflowPolicy;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    sync::Arc,
};

type Digest = [u8; 32];

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Selection {
    name: String,
    origin: String,
}

impl Selection {
    pub(super) fn new(name: &str, origin: &str) -> Self {
        Self {
            name: name.to_owned(),
            origin: origin.to_owned(),
        }
    }

    fn root(&self) -> CompileResult<ModuleIdentity> {
        named_root(&self.origin, &self.name)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Dependency {
    name: String,
    owner: PackageId,
    key: Digest,
    interface: Digest,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Header {
    compiler: String,
    selection: Selection,
    environment: String,
    checked_overflow: bool,
    platform: Digest,
    contracts: BTreeSet<Digest>,
    hosts: BTreeMap<String, PackageId>,
    dependencies: BTreeMap<String, Dependency>,
}

/// One immutable library pair. The compiler validates the imported semantics
/// against the implementation in the consumer's selected provider environment.
/// Neither file is an executable or grants runtime installation authority.
pub struct LibraryUnit {
    header: Header,
    owner: PackageId,
    key: Digest,
    interface: Digest,
    metadata: Vec<u8>,
    declarations: usize,
    implementation: Vec<u8>,
    syntax: usize,
    // Only an in-process producer can install these facts.
    checked: Option<CheckedSupplier>,
}

impl LibraryUnit {
    /// The producer's logical name, independent of the consumer's alias.
    pub fn name(&self) -> &str {
        &self.header.selection.name
    }

    /// Canonical owner derived from the producer's recorded origin and name.
    pub fn package(&self) -> &PackageId {
        &self.owner
    }

    /// Checked declaration and template identity. A match does not validate code.
    pub fn interface(&self) -> &[u8; 32] {
        &self.interface
    }

    /// The complete compiler-facing metadata file.
    pub fn metadata(&self) -> &[u8] {
        &self.metadata
    }

    /// The matching structural implementation file. Treat implementation
    /// records as sensitive even though they omit original source documents.
    pub fn implementation(&self) -> &[u8] {
        &self.implementation
    }

    /// Consume the checked pair, returning metadata followed by implementation.
    pub fn into_parts(self) -> (Vec<u8>, Vec<u8>) {
        (self.metadata, self.implementation)
    }

    pub(super) fn emit(
        header: Header,
        source: &SourceSnapshot,
        checked: &CheckedModule,
        output: LibraryOutput,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let root = header.selection.root()?;
        if &root != checked.module_identity() {
            return Err(source_error(
                "library selection differs from its checked root",
            ));
        }
        let projection = project(checked, cancel)?;
        let mut unit = Self::encode(
            header,
            source,
            &checked.inputs.source_reuse,
            projection,
            cancel,
        )?;
        if matches!(output, LibraryOutput::InProcess) {
            unit.checked = CheckedSupplier::capture(
                checked.program(),
                [&unit.owner],
                &checked.inputs.source_reuse,
                cancel,
            )
            .map_err(|_| EmbeddingError::Cancelled)?
            .remove(&unit.owner);
        }
        Ok(unit)
    }
}

fn project(checked: &CheckedModule, cancel: &CancellationToken) -> CompileResult<Projection> {
    let _stage = observe::span("pairs.project");
    let compilation = checked.compilation_input(NonZeroUsize::MIN, cancel)?;
    unit::project(&compilation, checked.module_identity().package(), cancel)
        .map_err(projection_error)
}

fn projection_error(error: UnitError) -> EmbeddingError {
    match error {
        UnitError::Cancelled => EmbeddingError::Cancelled,
        UnitError::Admission(error) => CheckedModule::admission_error(error),
        other => source_error(format!("cannot project library declarations: {other}")),
    }
}

/// Direct bindings and unaliased transitive inputs for one explicit root.
/// The host acquires both files of each unit. No dependency searches the disk.
#[derive(Clone, Default)]
pub struct LibraryInputs {
    units: BTreeMap<PackageId, Arc<LibraryUnit>>,
    direct: BTreeMap<String, Dependency>,
}

impl LibraryInputs {
    /// Add a direct alias or supply a transitive unit with no root visibility.
    /// Duplicate packages and duplicate or invalid names fail without changing
    /// the previous inventory.
    pub fn insert(
        &mut self,
        alias: Option<&str>,
        unit: impl Into<Arc<LibraryUnit>>,
    ) -> CompileResult<()> {
        let unit = unit.into();
        if self.units.contains_key(unit.package()) {
            return Err(source_error(format!(
                "duplicate or conflicting library unit {}",
                unit.name()
            )));
        }
        if let Some(alias) = alias {
            if !is_package_alias(alias) || self.direct.contains_key(alias) {
                return Err(source_error(format!(
                    "invalid or duplicate library alias {alias:?}"
                )));
            }
            self.direct.insert(
                alias.into(),
                Dependency {
                    name: unit.name().into(),
                    owner: unit.owner.clone(),
                    key: unit.key,
                    interface: unit.interface,
                },
            );
        }
        self.units.insert(unit.owner.clone(), unit);
        Ok(())
    }

    /// Whether this input has no supplied libraries.
    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    pub(super) fn fingerprint(
        &self,
        hash: &mut Hasher,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        check(cancel)?;
        hash.update(&(self.direct.len() as u64).to_le_bytes());
        for (alias, edge) in &self.direct {
            check(cancel)?;
            hash.update(&(alias.len() as u64).to_le_bytes());
            hash.update(alias.as_bytes());
            // Each dependency key commits to its entire transitive inventory.
            hash.update(&edge.key);
        }
        // Local producers retain authored locations. A serialized pair
        // instead reconstructs virtual documents without ordinary trivia.
        hash.update(&(self.units.len() as u64).to_le_bytes());
        for unit in self.units.values() {
            check(cancel)?;
            hash.update(&[u8::from(unit.checked.is_some())]);
            if let Some(supplier) = &unit.checked {
                hash.update(&unit.key);
                for file in supplier.documents() {
                    hash.update(&[1]);
                    fingerprint_document(hash, file, cancel)?;
                }
                hash.update(&[0]);
            }
        }
        Ok(())
    }

    pub(super) fn header(
        &self,
        selection: Selection,
        providers: &SourceProviders,
        environment: &str,
        overflow: OverflowPolicy,
    ) -> CompileResult<Header> {
        if let Some((_, unit)) = self.units.first_key_value() {
            check_policy(unit.header.checked_overflow, overflow)?;
        }
        let defaults = providers.library_defaults();
        Ok(Header {
            compiler: COMPILER_FINGERPRINT.into(),
            selection,
            environment: environment.into(),
            checked_overflow: overflow.is_checked(),
            platform: providers.unit_platform(),
            contracts: defaults.contracts.clone(),
            hosts: defaults.explicit.clone(),
            dependencies: self.direct.clone(),
        })
    }

    fn closure(&self, cancel: &CancellationToken) -> CompileResult<()> {
        let _stage = observe::span("pairs.closure");
        let mut pending = self.direct.values().collect::<Vec<_>>();
        let mut visited = BTreeSet::new();
        while let Some(edge) = pending.pop() {
            check(cancel)?;
            let unit = self.units.get(&edge.owner).ok_or_else(|| {
                source_error(format!("missing required library unit {}", edge.name))
            })?;
            if edge.key != unit.key || edge.name != unit.name() || edge.interface != unit.interface
            {
                return Err(source_error(format!(
                    "incompatible selection of library unit {}",
                    edge.name
                )));
            }
            if visited.insert(&unit.owner) {
                pending.extend(unit.header.dependencies.values());
            }
        }
        if let Some(owner) = self.units.keys().find(|owner| !visited.contains(owner)) {
            return Err(source_error(format!(
                "unreferenced transitive library unit {}",
                self.units[owner].name()
            )));
        }
        Ok(())
    }

    pub(super) fn assemble(
        &self,
        source: SourceSnapshot,
        root: &PackageId,
        providers: &SourceProviders,
        environment: &str,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        let _stage = observe::span("pairs.assemble");
        self.closure(cancel)?;
        let defaults = providers.library_defaults();
        let mut scopes = source.packages().scopes().clone();
        let caller = scopes
            .get_mut(root)
            .ok_or_else(|| source_error("missing script scope"))?;
        bind(caller, &self.direct)?;
        let mut aliases = DependencyAliases::from(&defaults.aliases);
        for (name, owner) in FOUNDATION.aliases() {
            aliases.insert(name, owner);
        }
        for (owner, unit) in &self.units {
            check(cancel)?;
            let header = &unit.header;
            if header.platform != providers.unit_platform()
                || header.environment != environment
                || header.checked_overflow != overflow.is_checked()
                || !header.contracts.is_subset(&defaults.contracts)
                || header
                    .hosts
                    .iter()
                    .any(|(name, id)| defaults.explicit.get(name) != Some(id))
            {
                return Err(source_error(format!(
                    "incompatible compiler options or providers for library unit {}",
                    unit.name()
                )));
            }
            let mut scope = PackageScope {
                dependency_aliases: aliases.clone(),
                prelude: defaults.prelude.clone(),
                selection_fingerprint: Some(unit.key.into()),
                test: false,
            };
            for (alias, owner) in &header.hosts {
                check(cancel)?;
                scope
                    .dependency_aliases
                    .insert(alias.clone(), owner.clone());
            }
            bind(&mut scope, &header.dependencies)?;
            if scopes.insert(owner.clone(), scope).is_some() {
                return Err(source_error(format!(
                    "conflicting package owner for library unit {}",
                    unit.name()
                )));
            }
        }
        let packages =
            PackageEnvironment::from_projection(scopes).map_err(|e| source_error(e.to_string()))?;
        Ok(source.with_packages(packages))
    }

    pub(super) fn suppliers(&self) -> Vec<&CheckedSupplier> {
        self.units
            .values()
            .filter_map(|unit| unit.checked.as_ref())
            .collect()
    }

    pub(super) fn documents(
        &self,
        db: &mut SemanticDb,
        cancel: &CancellationToken,
    ) -> CompileResult<Vec<Arc<SourceFile>>> {
        let mut documents = Vec::new();
        for unit in self.units.values() {
            if let Some(supplier) = &unit.checked {
                for file in supplier.documents() {
                    check(cancel)?;
                    documents.push(file.clone());
                }
            } else {
                unit.documents(&mut documents, db, cancel)?;
            }
        }
        Ok(documents)
    }

    pub(super) fn verify(
        &self,
        consumer: &SourceAnalysis,
        documents: &[Arc<SourceFile>],
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        let _stage = observe::span("pairs.verify");
        let mut receiver = consumer
            .inputs
            .source_providers
            .receiver(consumer.snapshot());
        // The wire reader emits each owner once in selection order, root first.
        // Inclusion preserves those exact physical files and rejects collisions.
        for group in documents
            .chunk_by(|a, b| a.module_identity().package() == b.module_identity().package())
        {
            check(cancel)?;
            let file = &group[0];
            let unit = &self.units[file.module_identity().package()];
            if consumer.snapshot.supplier_reused(unit.package()) {
                observe::count("pairs.admitted", 1);
                continue;
            }
            observe::count("pairs.checks", 1);
            let checked = receiver
                .check(file.id(), cancel)
                .map_err(|error| consumer.program_error(error))?;
            verify_documents(consumer, group, cancel)?;
            let record = checked.project(cancel).map_err(projection_error)?;
            if unit.header.interface(record.interface)? != unit.interface
                || record.metadata != unit.metadata[unit.declarations..]
                || record.implementation != unit.symbols()
            {
                return Err(source_error(format!(
                    "checked declarations differ for library unit {}",
                    unit.name()
                )));
            }
        }
        Ok(())
    }

    pub(super) fn context(&self) -> Option<LibraryContext> {
        let (_, first) = self.units.first_key_value()?;
        Some(LibraryContext {
            owners: Arc::new(self.units.keys().cloned().collect()),
            checked_overflow: first.header.checked_overflow,
        })
    }
}

// The HIR participation graph connects all siblings to their package hub.
// Only declared module edges prove that the producer could discover a file.
fn verify_documents(
    analysis: &SourceAnalysis,
    group: &[Arc<SourceFile>],
    cancel: &CancellationToken,
) -> CompileResult<()> {
    let snapshot = analysis.snapshot();
    let mut pending = vec![snapshot.module(group[0].id()).expect("checked root")];
    let mut declared = BTreeSet::new();
    while let Some(module) = pending.pop() {
        check(cancel)?;
        if !declared.insert(module.identity()) {
            return Err(source_error(format!(
                "duplicate implementation module {}",
                module.identity()
            )));
        }
        for declaration in &module.items().modules {
            check(cancel)?;
            let owner = module
                .identity()
                .child(&declaration.name)
                .map_err(|error| source_error(error.to_string()))?;
            let child = snapshot
                .module_by_identity(&owner)
                .filter(|child| child.source().inline_range().is_some() == declaration.inline)
                .ok_or_else(|| source_error(format!("missing implementation module {owner}")))?;
            pending.push(child);
        }
    }
    for file in group {
        check(cancel)?;
        observe::count("pairs.owner_probes", 1);
        let owner = file.module_identity();
        if !declared.contains(owner) {
            return Err(source_error(format!(
                "unreachable implementation module {owner}"
            )));
        }
    }
    Ok(())
}

fn bind(scope: &mut PackageScope, edges: &BTreeMap<String, Dependency>) -> CompileResult<()> {
    for (alias, edge) in edges {
        if !is_package_alias(alias)
            || scope
                .dependency_aliases
                .insert(alias.clone(), edge.owner.clone())
                .is_some()
        {
            return Err(source_error(format!(
                "invalid or conflicting library alias {alias:?}"
            )));
        }
    }
    Ok(())
}

fn check(cancel: &CancellationToken) -> CompileResult<()> {
    cancel.check().map_err(|_| EmbeddingError::Cancelled)
}

#[derive(Debug, Clone)]
pub(super) struct LibraryContext {
    owners: Arc<BTreeSet<PackageId>>,
    checked_overflow: bool,
}

impl LibraryContext {
    pub(super) fn contains(&self, owner: &PackageId) -> bool {
        self.owners.contains(owner)
    }

    pub(super) fn check_policy(&self, policy: OverflowPolicy) -> CompileResult<()> {
        check_policy(self.checked_overflow, policy)
    }
}

fn check_policy(checked: bool, policy: OverflowPolicy) -> CompileResult<()> {
    if checked != policy.is_checked() {
        return Err(source_error(
            "library overflow policy differs from lowering options",
        ));
    }
    Ok(())
}
