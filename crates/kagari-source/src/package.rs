//! Immutable package bindings supplied to source analysis, without acquisition policy.

use kagari_common::{
    identifier::is_package_alias,
    identity::{ModuleIdentity, PackageId},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display, Formatter},
};
use thiserror::Error;

const MAX_PACKAGES: usize = 4096;
const MAX_ALIAS_EDGES: usize = 16384;

/// Opaque digest of an exact package selection, not of source text or import aliases.
/// Package acquisition computes it; source analysis only retains and compares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackageSelectionFingerprint([u8; 32]);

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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageScope {
    /// Importer-local alias → canonical target package ID.
    /// In `Kagari.toml`'s `[dependencies]`, `rules = { package = "combat-rules", … }`
    /// contributes the key `rules`, not `combat-rules` or a source path.
    pub dependency_aliases: BTreeMap<String, PackageId>,
    /// Canonical module to import implicitly, independent of any alias.
    /// HIR resolves it against the captured modules and checks accessibility.
    pub prelude: Option<ModuleIdentity>,
    /// Absent when the caller supplies bindings without a resolved source package.
    pub selection_fingerprint: Option<PackageSelectionFingerprint>,
}

/// Immutable direct package bindings retained by source snapshots and their query results.
/// A package may have a lookup scope without owning a physical root document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageEnvironment {
    scopes: BTreeMap<PackageId, PackageScope>,
}

/// Invalid or conflicting inputs to a source analysis package environment.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PackageEnvironmentError {
    #[error("package environment exceeds package limit")]
    PackageLimitExceeded,
    #[error("package identity must not be empty")]
    EmptyPackageIdentity,
    #[error("package environment exceeds edge limit")]
    EdgeLimitExceeded,
    #[error("invalid package dependency alias {alias:?}")]
    InvalidAlias { alias: String },
    #[error("missing package scope for import defaults in {}", .package.0)]
    MissingImporter { package: PackageId },
    #[error("missing package for dependency {alias}")]
    MissingDependency { alias: String, target: PackageId },
    #[error("invalid prelude module identity `{module}`")]
    InvalidPreludeIdentity { module: ModuleIdentity },
    #[error("missing package for prelude `{module}`")]
    MissingPreludePackage { module: ModuleIdentity },
    #[error("package {} binds alias {alias:?} to {}, not {}", .importer.0, .existing.0, .requested.0)]
    ConflictingAlias {
        importer: PackageId,
        alias: String,
        existing: PackageId,
        requested: PackageId,
    },
    #[error("package {} already selects prelude `{existing}`, not `{requested}`", .importer.0)]
    ConflictingPrelude {
        importer: PackageId,
        existing: ModuleIdentity,
        requested: ModuleIdentity,
    },
    #[error("package dependency cycle at {}", .package.0)]
    DependencyCycle { package: PackageId },
}

impl PackageEnvironment {
    /// Validates a closed, bounded projection and rejects cycles in dependency aliases.
    /// A prelude is not an acquisition dependency. Acquisition separately checks
    /// versions, locks and source roots.
    pub fn new(scopes: BTreeMap<PackageId, PackageScope>) -> Result<Self, PackageEnvironmentError> {
        let environment = Self::from_projection(scopes)?;
        environment.validate_acyclic()?;
        Ok(environment)
    }

    /// Validates a bounded lookup projection, allowing reciprocal edges and rootless packages.
    /// Aliases and preludes must be valid and target packages in the map. This does
    /// not check module existence or whether the graph is suitable for acquisition.
    pub fn from_projection(
        scopes: BTreeMap<PackageId, PackageScope>,
    ) -> Result<Self, PackageEnvironmentError> {
        if scopes.len() > MAX_PACKAGES {
            return Err(PackageEnvironmentError::PackageLimitExceeded);
        }
        let environment = Self { scopes };
        let mut edge_count = 0;
        for (package, scope) in &environment.scopes {
            if package.0.is_empty() {
                return Err(PackageEnvironmentError::EmptyPackageIdentity);
            }
            edge_count += scope.dependency_aliases.len();
            if edge_count > MAX_ALIAS_EDGES {
                return Err(PackageEnvironmentError::EdgeLimitExceeded);
            }
            for (alias, target) in &scope.dependency_aliases {
                environment.validate_alias(alias, target)?;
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
        if !self.scopes.contains_key(&module.package) {
            return Err(PackageEnvironmentError::MissingPreludePackage {
                module: module.clone(),
            });
        }
        Ok(())
    }

    fn validate_acyclic(&self) -> Result<(), PackageEnvironmentError> {
        let mut complete = BTreeSet::new();
        for root in self.scopes.keys() {
            let mut active = BTreeSet::new();
            let mut pending = vec![(root, false)];
            while let Some((package, exit)) = pending.pop() {
                if exit {
                    active.remove(package);
                    complete.insert(package);
                    continue;
                }
                if complete.contains(package) {
                    continue;
                }
                if !active.insert(package) {
                    return Err(PackageEnvironmentError::DependencyCycle {
                        package: package.clone(),
                    });
                }
                pending.push((package, true));
                pending.extend(
                    self.scopes[package]
                        .dependency_aliases
                        .values()
                        .map(|target| (target, false)),
                );
            }
        }
        Ok(())
    }

    /// Adds a document owner to the set of available package scopes.
    pub(crate) fn include_owner(
        &mut self,
        owner: &PackageId,
    ) -> Result<(), PackageEnvironmentError> {
        if owner.0.is_empty() {
            return Err(PackageEnvironmentError::EmptyPackageIdentity);
        }
        if self.scopes.len() == MAX_PACKAGES && !self.scopes.contains_key(owner) {
            return Err(PackageEnvironmentError::PackageLimitExceeded);
        }
        self.scopes.entry(owner.clone()).or_default();
        Ok(())
    }

    /// Adds defaults only to the given importers of this unpublished projection.
    ///
    /// Both recipient and target scopes must already exist in this projection.
    /// Existing aliases and preludes must agree where defaults overlap; `None` leaves
    /// existing preludes untouched. Defaults do not alter package selection identities
    /// or turn lookup edges into acquisition dependencies.
    pub(crate) fn add_import_defaults<'a>(
        &mut self,
        importers: impl IntoIterator<Item = &'a PackageId>,
        aliases: &BTreeMap<String, PackageId>,
        prelude: Option<&ModuleIdentity>,
    ) -> Result<(), PackageEnvironmentError> {
        if aliases.len() > MAX_ALIAS_EDGES {
            return Err(PackageEnvironmentError::EdgeLimitExceeded);
        }
        for (alias, target) in aliases {
            self.validate_alias(alias, target)?;
        }
        if let Some(module) = prelude {
            self.validate_prelude(module)?;
        }

        let mut edge_count: usize = self
            .scopes
            .values()
            .map(|scope| scope.dependency_aliases.len())
            .sum();
        for importer in importers {
            let scope = self.scopes.get_mut(importer).ok_or_else(|| {
                PackageEnvironmentError::MissingImporter {
                    package: importer.clone(),
                }
            })?;
            for (alias, requested) in aliases {
                if let Some(existing) = scope.dependency_aliases.get(alias) {
                    if existing != requested {
                        return Err(PackageEnvironmentError::ConflictingAlias {
                            importer: importer.clone(),
                            alias: alias.clone(),
                            existing: existing.clone(),
                            requested: requested.clone(),
                        });
                    }
                    continue;
                }
                if edge_count == MAX_ALIAS_EDGES {
                    return Err(PackageEnvironmentError::EdgeLimitExceeded);
                }
                edge_count += 1;
                scope
                    .dependency_aliases
                    .insert(alias.clone(), requested.clone());
            }
            if let Some(requested) = prelude {
                match &scope.prelude {
                    Some(existing) if existing != requested => {
                        return Err(PackageEnvironmentError::ConflictingPrelude {
                            importer: importer.clone(),
                            existing: existing.clone(),
                            requested: requested.clone(),
                        });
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
        projection.add_import_defaults(importers, aliases, prelude)?;
        Ok(projection)
    }

    #[test]
    fn dependency_binding_needs_a_name_even_when_the_target_exists() {
        let target = PackageId("Self".into());
        for alias in ["Self", "_"] {
            let importer = PackageScope {
                dependency_aliases: [(alias.into(), target.clone())].into(),
                ..Default::default()
            };
            let scopes = [
                (PackageId("app".into()), importer),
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
        let app = PackageId("app".into());
        let dep = PackageId("dep".into());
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
            &back_edge.dependency_aliases,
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
        let app = PackageId("app".into());
        let library = PackageId("library".into());
        let mut module = ModuleIdentity {
            package: library.clone(),
            path: vec!["Self".into()],
        };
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
        module.path = vec!["exports".into(), "defaults".into()];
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
        let app = PackageId("app".into());
        let standalone = PackageId("standalone".into());
        let library = PackageId("library".into());
        let module = ModuleIdentity {
            package: library.clone(),
            path: Vec::new(),
        };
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
                dependency_aliases: defaults.clone(),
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
        let app = PackageId("app".into());
        let library = PackageId("library".into());
        let alternative = PackageId("alternative".into());
        let existing = ModuleIdentity {
            package: library.clone(),
            path: vec!["first".into()],
        };
        let requested = ModuleIdentity {
            package: library.clone(),
            path: vec!["second".into()],
        };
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
        let target = PackageId("library".into());
        let module = ModuleIdentity {
            package: target.clone(),
            path: Vec::new(),
        };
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
    fn lookup_projection_enforces_identity_and_size_limits() {
        let empty = [(PackageId(String::new()), PackageScope::default())].into();
        assert_eq!(
            PackageEnvironment::from_projection(empty),
            Err(PackageEnvironmentError::EmptyPackageIdentity)
        );
        let mut packages: BTreeMap<_, _> = (0..4096)
            .map(|index| (PackageId(format!("pkg{index}")), PackageScope::default()))
            .collect();
        let app = PackageId("app".into());
        let mut projection = PackageEnvironment::from_projection(packages.clone()).unwrap();
        assert_eq!(
            projection.include_owner(&app),
            Err(PackageEnvironmentError::PackageLimitExceeded)
        );
        packages.insert(app.clone(), PackageScope::default());
        assert_eq!(
            PackageEnvironment::from_projection(packages),
            Err(PackageEnvironmentError::PackageLimitExceeded)
        );

        let mut dense = PackageScope {
            dependency_aliases: (0..16384)
                .map(|index| (format!("dep{index}"), app.clone()))
                .collect(),
            ..Default::default()
        };
        let projection =
            PackageEnvironment::from_projection([(app.clone(), dense.clone())].into()).unwrap();
        let additional = ("extra".into(), app.clone());
        assert_eq!(
            with_defaults(
                &projection,
                slice::from_ref(&app),
                &[additional.clone()].into(),
                None
            ),
            Err(PackageEnvironmentError::EdgeLimitExceeded)
        );
        dense.dependency_aliases.insert(additional.0, additional.1);
        assert_eq!(
            PackageEnvironment::from_projection([(app, dense)].into()),
            Err(PackageEnvironmentError::EdgeLimitExceeded)
        );
    }
}
