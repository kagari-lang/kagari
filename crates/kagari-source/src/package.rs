//! Immutable package bindings supplied to source analysis, without acquisition policy.

use kagari_base::{
    identifier::is_package_alias,
    identity::{ModuleIdentity, PackageId},
};
use rpds::RedBlackTreeMapSync;
use serde::{Serialize, Serializer};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt::{self, Display, Formatter},
    ops::Index,
    sync::Arc,
};
use thiserror::Error;

/// Importer-local names in canonical spelling order. Clones share unchanged
/// tree nodes, so a supplier's private edges can extend the same defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct DependencyAliases(Arc<RedBlackTreeMapSync<String, PackageId>>);

impl DependencyAliases {
    pub fn len(&self) -> usize {
        self.0.size()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, alias: &str) -> Option<&PackageId> {
        self.0.get(alias)
    }

    pub fn contains_key(&self, alias: &str) -> bool {
        self.0.contains_key(alias)
    }

    /// Assigns a binding before projection and returns any previous target.
    pub fn insert(&mut self, alias: String, target: PackageId) -> Option<PackageId> {
        let old = self.get(&alias).cloned();
        Arc::make_mut(&mut self.0).insert_mut(alias, target);
        old
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &PackageId)> {
        self.0.iter()
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &PackageId> {
        self.0.values()
    }

    /// Start with the larger tree. Visit the smaller one in spelling order so
    /// the first conflict and the existing/requested roles stay deterministic.
    fn apply<E: From<PackageEnvironmentError>>(
        &mut self,
        importer: &PackageId,
        defaults: &Self,
        check: &impl Fn() -> Result<(), E>,
    ) -> Result<(), E> {
        if defaults.is_empty() || Arc::ptr_eq(&self.0, &defaults.0) {
            return Ok(());
        }
        let reverse = self.len() <= defaults.len();
        let (base, extra) = if reverse {
            (defaults, &*self)
        } else {
            (&*self, defaults)
        };
        let mut merged = base.clone();
        for (alias, target) in extra.iter() {
            check()?;
            match base.get(alias) {
                Some(prior) if prior != target => {
                    let (existing, requested) = if reverse {
                        (target, prior)
                    } else {
                        (prior, target)
                    };
                    return Err(PackageEnvironmentError::ConflictingAlias {
                        importer: importer.clone(),
                        alias: alias.clone(),
                        existing: existing.clone(),
                        requested: requested.clone(),
                    }
                    .into());
                }
                Some(_) => {}
                None => Arc::make_mut(&mut merged.0).insert_mut(alias.clone(), target.clone()),
            }
        }
        *self = merged;
        Ok(())
    }
}

impl From<BTreeMap<String, PackageId>> for DependencyAliases {
    fn from(bindings: BTreeMap<String, PackageId>) -> Self {
        bindings.into_iter().collect()
    }
}

impl From<&BTreeMap<String, PackageId>> for DependencyAliases {
    fn from(bindings: &BTreeMap<String, PackageId>) -> Self {
        bindings
            .iter()
            .map(|(alias, target)| (alias.clone(), target.clone()))
            .collect()
    }
}

impl<const N: usize> From<[(String, PackageId); N]> for DependencyAliases {
    fn from(bindings: [(String, PackageId); N]) -> Self {
        bindings.into_iter().collect()
    }
}

impl FromIterator<(String, PackageId)> for DependencyAliases {
    fn from_iter<T: IntoIterator<Item = (String, PackageId)>>(bindings: T) -> Self {
        Self(Arc::new(bindings.into_iter().collect()))
    }
}

impl Index<&str> for DependencyAliases {
    type Output = PackageId;

    fn index(&self, key: &str) -> &Self::Output {
        &self.0[key]
    }
}

impl Serialize for DependencyAliases {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter())
    }
}

impl<'a> IntoIterator for &'a DependencyAliases {
    type Item = (&'a String, &'a PackageId);
    type IntoIter = <&'a RedBlackTreeMapSync<String, PackageId> as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Opaque digest of an exact package selection, not of source text or import aliases.
/// Package acquisition computes it; source analysis only retains and compares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackageSelectionFingerprint([u8; 32]);

impl PackageSelectionFingerprint {
    /// Borrows the exact digest supplied by package acquisition.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<[u8; 32]> for PackageSelectionFingerprint {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl Display for PackageSelectionFingerprint {
    /// Writes the digest as 64 lowercase hexadecimal characters.
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// One package's direct import aliases, implicit prelude and optional selection identity.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct PackageScope {
    /// Include test-only items while analyzing this package as a test root.
    pub test: bool,
    /// Importer-local alias → canonical target package ID.
    /// In `Kagari.toml`'s `[dependencies]`, `rules = { package = "combat-rules", … }`
    /// contributes the key `rules`, not `combat-rules` or a source path.
    pub dependency_aliases: DependencyAliases,
    /// Canonical module to import implicitly, independent of any alias.
    /// HIR resolves it against the captured modules and checks accessibility.
    pub prelude: Option<ModuleIdentity>,
    /// Absent when the caller supplies bindings without a resolved source package.
    pub selection_fingerprint: Option<PackageSelectionFingerprint>,
}

/// Immutable direct package bindings retained by source snapshots and their query results.
/// A package may have a lookup scope without owning a physical root document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct PackageEnvironment {
    scopes: BTreeMap<PackageId, PackageScope>,
}

/// Invalid or conflicting inputs to a source analysis package environment.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PackageEnvironmentError {
    #[error("package identity must not be empty")]
    EmptyPackageIdentity,
    #[error("invalid package dependency alias {alias:?}")]
    InvalidAlias { alias: String },
    #[error("missing package scope for import defaults in {package}")]
    MissingImporter { package: PackageId },
    #[error("missing package for dependency {alias}")]
    MissingDependency { alias: String, target: PackageId },
    #[error("invalid prelude module identity `{module}`")]
    InvalidPreludeIdentity { module: ModuleIdentity },
    #[error("missing package for prelude `{module}`")]
    MissingPreludePackage { module: ModuleIdentity },
    #[error("package {importer} binds alias {alias:?} to {existing}, not {requested}")]
    ConflictingAlias {
        importer: PackageId,
        alias: String,
        existing: PackageId,
        requested: PackageId,
    },
    #[error("package {importer} already selects prelude `{existing}`, not `{requested}`")]
    ConflictingPrelude {
        importer: PackageId,
        existing: ModuleIdentity,
        requested: ModuleIdentity,
    },
    #[error("package dependency cycle at {package}")]
    DependencyCycle { package: PackageId },
}

impl PackageEnvironment {
    /// Validates a closed projection and rejects cycles in dependency aliases.
    /// A prelude is not an acquisition dependency. Acquisition separately checks
    /// versions, locks and source roots.
    pub fn new(scopes: BTreeMap<PackageId, PackageScope>) -> Result<Self, PackageEnvironmentError> {
        let environment = Self::from_projection(scopes)?;
        environment.validate_acyclic()?;
        Ok(environment)
    }

    /// Validates a lookup projection, allowing reciprocal edges and rootless packages.
    /// Aliases and preludes must be valid and target packages in the map. This does
    /// not check module existence or whether the graph is suitable for acquisition.
    pub fn from_projection(
        scopes: BTreeMap<PackageId, PackageScope>,
    ) -> Result<Self, PackageEnvironmentError> {
        let environment = Self { scopes };
        let mut checked = BTreeSet::new();
        for (package, scope) in &environment.scopes {
            if package.is_empty() {
                return Err(PackageEnvironmentError::EmptyPackageIdentity);
            }
            let aliases = &scope.dependency_aliases;
            if Arc::strong_count(&aliases.0) == 1 || checked.insert(Arc::as_ptr(&aliases.0)) {
                for (alias, target) in aliases {
                    environment.validate_alias(alias, target)?;
                }
            }
            if let Some(module) = &scope.prelude {
                environment.validate_prelude(module)?;
            }
        }
        Ok(environment)
    }

    fn validate_alias(
        &self,
        alias: &str,
        target: &PackageId,
    ) -> Result<(), PackageEnvironmentError> {
        if !is_package_alias(alias) {
            return Err(PackageEnvironmentError::InvalidAlias {
                alias: alias.to_owned(),
            });
        }
        if !self.scopes.contains_key(target) {
            return Err(PackageEnvironmentError::MissingDependency {
                alias: alias.to_owned(),
                target: target.clone(),
            });
        }
        Ok(())
    }

    fn validate_prelude(&self, module: &ModuleIdentity) -> Result<(), PackageEnvironmentError> {
        if module.validate_source().is_err() {
            return Err(PackageEnvironmentError::InvalidPreludeIdentity {
                module: module.clone(),
            });
        }
        if !self.scopes.contains_key(module.package()) {
            return Err(PackageEnvironmentError::MissingPreludePackage {
                module: module.clone(),
            });
        }
        Ok(())
    }

    fn validate_acyclic(&self) -> Result<(), PackageEnvironmentError> {
        let mut complete = BTreeSet::new();
        for (root, scope) in &self.scopes {
            if complete.contains(root) {
                continue;
            }
            // Keep one iterator per active package. Pushing all destinations
            // eagerly would expand shared alias fanout into the DFS stack.
            let mut active = BTreeSet::from([root]);
            let mut pending = vec![(root, scope.dependency_aliases.values().rev())];
            while let Some((owner, edges)) = pending.last_mut() {
                let Some(target) = edges.next() else {
                    active.remove(*owner);
                    complete.insert(*owner);
                    pending.pop();
                    continue;
                };
                if complete.contains(target) {
                    continue;
                }
                if !active.insert(target) {
                    return Err(PackageEnvironmentError::DependencyCycle {
                        package: target.clone(),
                    });
                }
                pending.push((
                    target,
                    self.scopes[target].dependency_aliases.values().rev(),
                ));
            }
        }
        Ok(())
    }

    /// Adds a document owner to the set of available package scopes.
    pub(crate) fn include_owner(
        &mut self,
        owner: &PackageId,
    ) -> Result<(), PackageEnvironmentError> {
        if owner.is_empty() {
            return Err(PackageEnvironmentError::EmptyPackageIdentity);
        }
        self.scopes.entry(owner.clone()).or_default();
        Ok(())
    }

    /// Adds defaults only to the given importers of this unpublished projection.
    /// Both recipient and target scopes must exist. Existing bindings must agree.
    /// Defaults do not change selection identities or acquisition dependencies.
    pub(crate) fn add_import_defaults<'a, E: From<PackageEnvironmentError>>(
        &mut self,
        importers: impl IntoIterator<Item = &'a PackageId>,
        aliases: &DependencyAliases,
        prelude: Option<&ModuleIdentity>,
        check: impl Fn() -> Result<(), E>,
    ) -> Result<(), E> {
        for (alias, target) in aliases.iter() {
            check()?;
            self.validate_alias(alias, target)?;
        }
        if let Some(module) = prelude {
            self.validate_prelude(module)?;
        }

        // A second shared layer (e.g. foundation plus profile) must not
        // replay the same merge for every importer. Keep both roots alive
        // for this batch only. Distinct owner maps still merge independently.
        let mut merged = BTreeMap::<_, (DependencyAliases, DependencyAliases)>::new();
        for importer in importers {
            check()?;
            let scope = self.scopes.get_mut(importer).ok_or_else(|| {
                PackageEnvironmentError::MissingImporter {
                    package: importer.clone(),
                }
            })?;
            let current = &mut scope.dependency_aliases;
            if !aliases.is_empty() && !current.is_empty() && Arc::strong_count(&current.0) > 1 {
                match merged.entry(Arc::as_ptr(&current.0)) {
                    Entry::Occupied(entry) => *current = entry.get().1.clone(),
                    Entry::Vacant(entry) => {
                        let prior = current.clone();
                        current.apply(importer, aliases, &check)?;
                        entry.insert((prior, current.clone()));
                    }
                }
            } else {
                current.apply(importer, aliases, &check)?;
            }
            if let Some(requested) = prelude {
                match &scope.prelude {
                    Some(existing) if existing != requested => {
                        return Err(PackageEnvironmentError::ConflictingPrelude {
                            importer: importer.clone(),
                            existing: existing.clone(),
                            requested: requested.clone(),
                        }
                        .into());
                    }
                    Some(_) => {}
                    None => scope.prelude = Some(requested.clone()),
                }
            }
        }
        Ok(())
    }

    pub fn scopes(&self) -> &BTreeMap<PackageId, PackageScope> {
        &self.scopes
    }

    pub fn scope(&self, package: &PackageId) -> Option<&PackageScope> {
        self.scopes.get(package)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::slice;

    fn with_defaults(
        selection: &PackageEnvironment,
        importers: &[PackageId],
        aliases: &BTreeMap<String, PackageId>,
        prelude: Option<&ModuleIdentity>,
    ) -> Result<PackageEnvironment, PackageEnvironmentError> {
        let mut projection = selection.clone();
        projection.add_import_defaults(importers, &aliases.clone().into(), prelude, || {
            Ok::<_, PackageEnvironmentError>(())
        })?;
        Ok(projection)
    }

    #[test]
    fn dependency_binding_needs_a_name_even_when_the_target_exists() {
        let target = PackageId::new("Self");
        for alias in ["Self", "_"] {
            let importer = PackageScope {
                dependency_aliases: [(alias.into(), target.clone())].into(),
                ..Default::default()
            };
            let scopes = [
                (PackageId::new("app"), importer),
                (target.clone(), PackageScope::default()),
            ]
            .into();
            assert_eq!(
                PackageEnvironment::from_projection(scopes),
                Err(PackageEnvironmentError::InvalidAlias {
                    alias: alias.into()
                })
            );
        }
    }

    #[test]
    fn lookup_requires_closed_endpoints_but_strict_selection_also_rejects_cycles() {
        let app = PackageId::new("app");
        let dep = PackageId::new("dep");
        let scope = PackageScope {
            dependency_aliases: [("dep".into(), dep.clone())].into(),
            ..Default::default()
        };
        assert_eq!(
            PackageEnvironment::from_projection([(app.clone(), scope.clone())].into()),
            Err(PackageEnvironmentError::MissingDependency {
                alias: "dep".into(),
                target: dep.clone(),
            })
        );
        let back_edge = PackageScope {
            dependency_aliases: [("app".into(), app.clone())].into(),
            ..Default::default()
        };
        let selection = PackageEnvironment::new(
            [
                (app.clone(), scope.clone()),
                (dep.clone(), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap();
        let projection = with_defaults(
            &selection,
            slice::from_ref(&dep),
            &[("app".into(), app.clone())].into(),
            None,
        )
        .unwrap();
        let scopes = BTreeMap::from([(app.clone(), scope), (dep.clone(), back_edge)]);
        assert_eq!(
            PackageEnvironment::from_projection(scopes.clone()),
            Ok(projection.clone())
        );
        assert_eq!(
            projection.scope(&app).unwrap().dependency_aliases["dep"],
            dep
        );
        assert_eq!(
            projection.scope(&dep).unwrap().dependency_aliases["app"],
            app
        );
        assert_eq!(
            PackageEnvironment::new(scopes),
            Err(PackageEnvironmentError::DependencyCycle { package: app })
        );
    }

    #[test]
    fn prelude_requires_a_valid_identity_and_package_but_is_not_an_acquisition_edge() {
        let app = PackageId::new("app");
        let library = PackageId::new("library");
        let mut module = ModuleIdentity::new(library.clone(), ["Self"]).unwrap();
        let scope = |module: &ModuleIdentity| PackageScope {
            prelude: Some(module.clone()),
            ..Default::default()
        };
        let library_scope = PackageScope {
            dependency_aliases: [("app".into(), app.clone())].into(),
            ..Default::default()
        };
        assert_eq!(
            PackageEnvironment::from_projection(
                [
                    (app.clone(), scope(&module)),
                    (library.clone(), library_scope.clone()),
                ]
                .into(),
            ),
            Err(PackageEnvironmentError::InvalidPreludeIdentity {
                module: module.clone(),
            })
        );
        module = ModuleIdentity::new(library.clone(), ["exports", "defaults"]).unwrap();
        assert_eq!(
            PackageEnvironment::from_projection([(app.clone(), scope(&module))].into()),
            Err(PackageEnvironmentError::MissingPreludePackage {
                module: module.clone(),
            })
        );
        let selection = PackageEnvironment::new(
            [(app.clone(), scope(&module)), (library, library_scope)].into(),
        )
        .unwrap();
        assert_eq!(
            selection.scope(&app).unwrap().prelude.as_ref(),
            Some(&module)
        );
    }

    #[test]
    fn import_defaults_extend_only_listed_scopes_without_reselecting_packages() {
        let app = PackageId::new("app");
        let standalone = PackageId::new("standalone");
        let library = PackageId::new("library");
        let module = ModuleIdentity::root(library.clone());
        let app_scope = PackageScope {
            dependency_aliases: [("existing".into(), library.clone())].into(),
            selection_fingerprint: Some([7; 32].into()),
            ..Default::default()
        };
        let selection = PackageEnvironment::new(
            [
                (app.clone(), app_scope.clone()),
                (
                    library.clone(),
                    PackageScope {
                        selection_fingerprint: Some([8; 32].into()),
                        ..Default::default()
                    },
                ),
            ]
            .into(),
        )
        .unwrap();
        let defaults = BTreeMap::from([("default_lib".into(), library.clone())]);
        let importers = [app.clone(), standalone.clone()];
        let mut available = selection.clone();
        available.include_owner(&standalone).unwrap();
        let projection = with_defaults(&available, &importers, &defaults, Some(&module)).unwrap();

        assert_eq!(selection.scope(&app), Some(&app_scope));
        assert_eq!(selection.scope(&standalone), None);
        assert_eq!(projection.scope(&library), selection.scope(&library));
        assert_eq!(
            projection.scope(&app),
            Some(&PackageScope {
                test: false,
                dependency_aliases: [
                    ("default_lib".into(), library.clone()),
                    ("existing".into(), library.clone()),
                ]
                .into(),
                prelude: Some(module.clone()),
                selection_fingerprint: app_scope.selection_fingerprint,
            })
        );
        assert_eq!(
            projection.scope(&standalone),
            Some(&PackageScope {
                test: false,
                dependency_aliases: defaults.clone().into(),
                prelude: Some(module.clone()),
                selection_fingerprint: None,
            })
        );
        assert_eq!(
            with_defaults(&projection, &importers, &defaults, Some(&module)),
            Ok(projection.clone())
        );
        assert_eq!(
            with_defaults(&projection, &importers, &defaults, None),
            Ok(projection)
        );
    }

    #[test]
    fn import_defaults_reject_conflicting_aliases_and_preludes() {
        let app = PackageId::new("app");
        let library = PackageId::new("library");
        let alternative = PackageId::new("alternative");
        let existing = ModuleIdentity::new(library.clone(), ["first"]).unwrap();
        let requested = ModuleIdentity::new(library.clone(), ["second"]).unwrap();
        let selection = PackageEnvironment::new(
            [
                (
                    app.clone(),
                    PackageScope {
                        dependency_aliases: [("profile".into(), library.clone())].into(),
                        prelude: Some(existing.clone()),
                        ..Default::default()
                    },
                ),
                (library.clone(), PackageScope::default()),
                (alternative.clone(), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap();
        assert_eq!(
            with_defaults(
                &selection,
                slice::from_ref(&app),
                &[("profile".into(), alternative.clone())].into(),
                None,
            ),
            Err(PackageEnvironmentError::ConflictingAlias {
                importer: app.clone(),
                alias: "profile".into(),
                existing: library,
                requested: alternative,
            })
        );
        assert_eq!(
            with_defaults(
                &selection,
                slice::from_ref(&app),
                &BTreeMap::new(),
                Some(&requested)
            ),
            Err(PackageEnvironmentError::ConflictingPrelude {
                importer: app,
                existing,
                requested,
            })
        );
    }

    #[test]
    fn import_defaults_do_not_synthesize_target_scopes() {
        let selection = PackageEnvironment::default();
        let target = PackageId::new("library");
        let module = ModuleIdentity::root(target.clone());
        assert_eq!(
            with_defaults(
                &selection,
                slice::from_ref(&target),
                &[("library".into(), target.clone())].into(),
                None,
            ),
            Err(PackageEnvironmentError::MissingDependency {
                alias: "library".into(),
                target: target.clone(),
            })
        );
        assert_eq!(
            with_defaults(&selection, &[target], &BTreeMap::new(), Some(&module)),
            Err(PackageEnvironmentError::MissingPreludePackage { module })
        );
    }

    #[test]
    fn large_projections_still_validate_owners_and_closed_edges() {
        assert_eq!(
            PackageEnvironment::from_projection(
                [(PackageId::new(""), PackageScope::default())].into()
            ),
            Err(PackageEnvironmentError::EmptyPackageIdentity)
        );
        let mut packages: BTreeMap<_, _> = (0..4096)
            .map(|i| (PackageId::from(format!("pkg{i}")), PackageScope::default()))
            .collect();
        let app = PackageId::new("app");
        let mut projection = PackageEnvironment::from_projection(packages.clone()).unwrap();
        projection.include_owner(&app).unwrap();
        packages.insert(app.clone(), PackageScope::default());
        assert_eq!(projection, PackageEnvironment::new(packages).unwrap());
        let target = PackageId::new("pkg0");
        let projection = PackageEnvironment::new(
            [
                (app.clone(), PackageScope::default()),
                (target.clone(), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap();
        let aliases: BTreeMap<_, _> = (0..16384)
            .map(|i| (format!("dep{i}"), target.clone()))
            .collect();
        let dense = with_defaults(&projection, slice::from_ref(&app), &aliases, None).unwrap();
        let extra = [("extra".into(), target.clone())].into();
        let extended = with_defaults(&dense, slice::from_ref(&app), &extra, None).unwrap();
        assert_eq!(dense.scope(&app).unwrap().dependency_aliases.len(), 16384);
        let bindings = &extended.scope(&app).unwrap().dependency_aliases;
        assert_eq!(bindings.len(), 16385);
        assert_eq!(bindings["extra"], target);
        assert_eq!(
            PackageEnvironment::new(extended.scopes.clone()).unwrap(),
            extended
        );
        let mut missing = extended.scopes;
        missing.remove(&target);
        assert_eq!(
            PackageEnvironment::from_projection(missing),
            Err(PackageEnvironmentError::MissingDependency {
                alias: "dep0".into(),
                target
            })
        );
    }

    #[test]
    fn shared_defaults_preserve_scope_isolation_and_diagnostic_order() {
        let owners: Vec<_> = (0..256)
            .map(|i| PackageId::from(format!("app{i}")))
            .collect();
        let scopes = owners
            .iter()
            .map(|id| (id.clone(), PackageScope::default()))
            .collect();
        let mut projection = PackageEnvironment::new(scopes).unwrap();
        for group in 0..2 {
            let defaults = (0..32)
                .map(|i| (format!("dep{group}_{i}"), owners[i].clone()))
                .collect();
            projection = with_defaults(&projection, &owners, &defaults, None).unwrap();
        }
        let local = [("local".into(), owners[0].clone())].into();
        let extended = with_defaults(&projection, &owners[..1], &local, None).unwrap();
        let first = &extended.scope(&owners[0]).unwrap().dependency_aliases;
        let last = &extended.scope(&owners[255]).unwrap().dependency_aliases;
        assert_eq!(first.len(), 65);
        assert_eq!(first["local"], owners[0]);
        assert_eq!(last.len(), 64);
        assert_eq!(last["dep1_31"], owners[31]);
        assert!(!last.contains_key("local"));
        assert_eq!(
            projection.scope(&owners[0]).unwrap().dependency_aliases,
            *last
        );
        // The larger incoming map is used as the base. Report the original
        // importer binding as existing even when probing in reverse.
        let mut conflicts: BTreeMap<_, _> = (0..66)
            .map(|i| (format!("new{i}"), owners[0].clone()))
            .collect();
        conflicts.insert("local".into(), owners[1].clone());
        conflicts.insert("dep0_2".into(), owners[3].clone());
        assert_eq!(
            with_defaults(&extended, &owners, &conflicts, None),
            Err(PackageEnvironmentError::ConflictingAlias {
                importer: owners[0].clone(),
                alias: "dep0_2".into(),
                existing: owners[2].clone(),
                requested: owners[3].clone()
            })
        );
    }
}
