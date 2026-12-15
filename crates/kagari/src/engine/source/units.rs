//! Explicit compiler inputs. A unit carries the checked external interface
//! and the implementation needed to close demands in a different root.
//! Structural validation is followed by rechecking in the consuming session.

mod syntax;
mod wire;

use super::{
    CheckedModule, analysis::SourceAnalysis, inputs::source_error, standalone::named_root,
};
use crate::{CompileResult, engine::source_providers::ProviderSelection, error::EmbeddingError};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identifier::is_package_alias,
    identity::{ModuleIdentity, PackageId},
};
use kagari_compiler::source::{
    COMPILER_FINGERPRINT,
    unit::{self, Projection, UnitError},
};
use kagari_core_source::LIBRARY as FOUNDATION;
use kagari_package::modules::ModuleLimits;
use kagari_sema::db::ProjectView;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::SourceSnapshot,
};
use kagari_types::arithmetic::OverflowPolicy;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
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
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        let root = header.selection.root()?;
        if &root != checked.module_identity() {
            return Err(source_error(
                "library selection differs from its checked root",
            ));
        }
        let projection = project(checked, cancel)?;
        Self::encode(header, source, projection, cancel)
    }
}

fn project(checked: &CheckedModule, cancel: &CancellationToken) -> CompileResult<Projection> {
    let compilation = checked.compilation_input(cancel)?;
    unit::project(&compilation, checked.module_identity().package(), cancel).map_err(|error| {
        match error {
            UnitError::Cancelled => EmbeddingError::Cancelled,
            other => source_error(format!("cannot project library declarations: {other}")),
        }
    })
}

/// Direct bindings and unaliased transitive inputs for one explicit root.
/// The host acquires both files of each unit. No dependency searches the disk.
#[derive(Default)]
pub struct LibraryInputs {
    units: BTreeMap<PackageId, LibraryUnit>,
    direct: BTreeMap<String, Dependency>,
    bytes: usize,
}

// Bound the complete explicit closure independently of per-file decoding.
const MAX_UNITS: usize = 256;
const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;

impl LibraryInputs {
    /// Add a direct alias or supply a transitive unit with no root visibility.
    /// Duplicate packages, duplicate or invalid names and oversized graphs fail
    /// without changing the previous inventory.
    pub fn insert(&mut self, alias: Option<&str>, unit: LibraryUnit) -> CompileResult<()> {
        let total = self.bytes + unit.metadata.len() + unit.implementation.len();
        if self.units.len() >= MAX_UNITS || total > MAX_INPUT_BYTES {
            return Err(source_error("library input limit exceeded"));
        }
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
        self.bytes = total;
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
        Ok(())
    }

    pub(super) fn header(
        &self,
        selection: Selection,
        providers: &ProviderSelection,
        environment: &str,
        overflow: OverflowPolicy,
    ) -> CompileResult<Header> {
        if let Some((_, unit)) = self.units.first_key_value() {
            check_policy(unit.header.checked_overflow, overflow)?;
        }
        let defaults = providers.providers.library_defaults();
        Ok(Header {
            compiler: COMPILER_FINGERPRINT.into(),
            selection,
            environment: environment.into(),
            checked_overflow: overflow.is_checked(),
            platform: providers.providers.unit_platform(),
            contracts: defaults.contracts.clone(),
            hosts: defaults.explicit.clone(),
            dependencies: self.direct.clone(),
        })
    }

    fn closure(&self, cancel: &CancellationToken) -> CompileResult<()> {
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
        providers: &ProviderSelection,
        environment: &str,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceSnapshot> {
        self.closure(cancel)?;
        let defaults = providers.providers.library_defaults();
        let mut scopes = source.packages().scopes().clone();
        let caller = scopes
            .get_mut(root)
            .ok_or_else(|| source_error("missing script scope"))?;
        bind(caller, &self.direct)?;
        let mut documents = Vec::new();
        let limits = ModuleLimits::default();
        let mut remaining = limits.max_total_bytes;
        let foundation = FOUNDATION.aliases();
        for (owner, unit) in &self.units {
            check(cancel)?;
            let header = &unit.header;
            if header.platform != providers.providers.unit_platform()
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
                dependency_aliases: defaults.aliases.clone(),
                prelude: defaults.prelude.clone(),
                selection_fingerprint: Some(unit.key.into()),
            };
            scope.dependency_aliases.extend(foundation.clone());
            scope.dependency_aliases.extend(header.hosts.clone());
            bind(&mut scope, &header.dependencies)?;
            if scopes.insert(owner.clone(), scope).is_some() {
                return Err(source_error(format!(
                    "conflicting package owner for library unit {}",
                    unit.name()
                )));
            }
            unit.documents(&mut documents, &mut remaining, limits.max_modules, cancel)?;
        }
        let packages =
            PackageEnvironment::from_projection(scopes).map_err(|e| source_error(e.to_string()))?;
        Ok(source
            .include_files(documents, cancel)?
            .with_packages(packages))
    }

    pub(super) fn verify(
        &self,
        snapshot: &ProjectView,
        providers: &ProviderSelection,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        for unit in self.units.values() {
            check(cancel)?;
            let root = ModuleIdentity::root(unit.owner.clone());
            let file = snapshot
                .physical_sources()
                .module(&root)
                .ok_or_else(|| source_error(format!("missing library root {}", unit.name())))?;
            let analysis = SourceAnalysis::capture(
                snapshot.clone(),
                file.id(),
                None,
                providers.clone(),
                None,
            )?;
            let checked = analysis.check(cancel)?;
            // A hostile pair can add an orphan physical file without
            // changing the declarations independently checked from its root.
            for file in snapshot.physical_sources().files() {
                check(cancel)?;
                let owner = file.module_identity();
                if owner.package() == unit.package()
                    && checked.program().dependencies(owner).is_none()
                {
                    return Err(source_error(format!(
                        "unreachable implementation module {owner}"
                    )));
                }
            }
            let record = project(&checked, cancel)?;
            if unit.header.interface(record.interface)? != unit.interface
                || record.metadata != unit.metadata[unit.declarations..]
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
