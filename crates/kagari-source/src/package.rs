//! Immutable package bindings supplied to source analysis, without acquisition policy.

use kagari_common::{identifier::is_package_alias, identity::PackageId};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display, Formatter},
};
use thiserror::Error;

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

/// One package's direct import aliases and optional selection identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageScope {
    /// Importer-local alias → canonical target package ID.
    /// In `Kagari.toml`'s `[dependencies]`, `rules = { package = "combat-rules", … }`
    /// contributes the key `rules`, not `combat-rules` or a source path.
    pub dependency_aliases: BTreeMap<String, PackageId>,
    /// Absent when the caller supplies bindings without a resolved source package.
    pub selection_fingerprint: Option<PackageSelectionFingerprint>,
}

/// Validated source-package scopes retained by snapshots and their query results.
/// Installed native declarations remain a separate explicit compiler input.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageEnvironment {
    scopes: BTreeMap<PackageId, PackageScope>,
}

/// A package graph that cannot be retained as a source analysis environment.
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
    #[error("missing package for dependency {alias}")]
    MissingDependency { alias: String, target: PackageId },
    #[error("package dependency cycle at {}", .package.0)]
    DependencyCycle { package: PackageId },
}

impl PackageEnvironment {
    /// Validates a closed, bounded, acyclic graph of direct source-package bindings.
    /// Missing entries in an empty environment grant no cross-package imports.
    pub fn new(scopes: BTreeMap<PackageId, PackageScope>) -> Result<Self, PackageEnvironmentError> {
        if scopes.len() > 4096 {
            return Err(PackageEnvironmentError::PackageLimitExceeded);
        }
        let mut edge_count = 0usize;
        for (package, scope) in &scopes {
            if package.0.is_empty() {
                return Err(PackageEnvironmentError::EmptyPackageIdentity);
            }
            for (alias, target) in &scope.dependency_aliases {
                edge_count += 1;
                if edge_count > 16384 {
                    return Err(PackageEnvironmentError::EdgeLimitExceeded);
                }
                if !is_package_alias(alias) {
                    return Err(PackageEnvironmentError::InvalidAlias {
                        alias: alias.clone(),
                    });
                }
                if !scopes.contains_key(target) {
                    return Err(PackageEnvironmentError::MissingDependency {
                        alias: alias.clone(),
                        target: target.clone(),
                    });
                }
            }
        }
        let mut complete = BTreeSet::new();
        for root in scopes.keys() {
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
                    scopes[package]
                        .dependency_aliases
                        .values()
                        .map(|target| (target, false)),
                );
            }
        }
        Ok(Self { scopes })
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
                PackageEnvironment::new(scopes),
                Err(PackageEnvironmentError::InvalidAlias {
                    alias: alias.into()
                })
            );
        }
    }

    #[test]
    fn package_graph_distinguishes_missing_targets_from_cycles() {
        let app = PackageId("app".into());
        let missing = PackageId("missing".into());
        let mut scope = PackageScope {
            dependency_aliases: [("dep".into(), missing.clone())].into(),
            ..Default::default()
        };
        assert_eq!(
            PackageEnvironment::new([(app.clone(), scope.clone())].into()),
            Err(PackageEnvironmentError::MissingDependency {
                alias: "dep".into(),
                target: missing,
            })
        );
        scope.dependency_aliases.insert("dep".into(), app.clone());
        assert_eq!(
            PackageEnvironment::new([(app.clone(), scope)].into()),
            Err(PackageEnvironmentError::DependencyCycle { package: app })
        );
    }
}
