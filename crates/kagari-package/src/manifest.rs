//! Strict manifest parsing and dependency inheritance, independent of IO.

mod normalize;

#[cfg(test)]
mod tests;

use crate::{error::PackageError, identity::MAX_PACKAGE_NAME_BYTES};
use kagari_base::{cancellation::CancellationToken, identifier::is_package_alias};
use semver::{Version, VersionReq};
use serde::Deserialize;
use std::collections::BTreeMap;
use toml::from_str;

pub const MANIFEST_NAME: &str = "Kagari.toml";
pub const LOCK_NAME: &str = "Kagari.lock";
pub const DEFAULT_ROOT: &str = "src/lib.kgr";
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

/// Checks the spelling and identity length of a manifest package name.
/// Package names may contain hyphens and keywords, unlike import aliases.
pub fn is_package_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= MAX_PACKAGE_NAME_BYTES
        && name != "_"
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Parsed configuration. Use [`Manifest::normalize`] to apply dependency inheritance.
///
/// Unknown fields are errors, including unsupported Cargo features. A virtual
/// workspace has `workspace` but no `package` and cannot declare dependencies.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub package: Option<Package>,
    pub workspace: Option<Workspace>,
    /// Optional editor declaration export directory, relative to this manifest.
    pub declarations_dir: Option<String>,
    /// Editor-only aliases for generated importers, keyed by exact declaration package ID.
    /// Each alias names another package ID in the same declaration tree, not a path.
    #[serde(default)]
    pub declaration_imports: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, Dependency>,
}

/// One package's metadata; its root is a module, not an execution entrypoint.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub name: String,
    pub version: Version,
    #[serde(default = "default_root")]
    pub root: String,
    /// Explicit owning workspace directory, relative to this manifest.
    pub workspace: Option<String>,
}

/// Cargo-style package grouping and explicit dependency inheritance.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Workspace {
    #[serde(default)]
    pub members: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    pub default_members: Option<Vec<String>>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, Dependency>,
}

/// A dependency declaration. Initial acquisition supports paths and host inputs.
///
/// `host` names an explicitly supplied host package key; it never reads a global
/// registry or grants access to runtime registration. `version` constrains the
/// supplied package, using Cargo-compatible semantic version requirements.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub package: Option<String>,
    pub version: Option<VersionReq>,
    pub path: Option<String>,
    pub host: Option<String>,
    pub workspace: Option<bool>,
}

/// A normalized source request with an unambiguous path base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencySource {
    /// Portable directory relative to the approved input root.
    Path(String),
    /// An exact entry in the caller's immutable host input collection.
    Host(String),
}

/// A direct dependency after explicit workspace inheritance and validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyRequirement {
    pub package: String,
    pub version: Option<VersionReq>,
    pub source: DependencySource,
    /// Origin of the actual declaration, including the dependency alias.
    pub origin: String,
}

/// Validated package inputs ready for graph acquisition.
#[derive(Debug, Clone)]
pub struct PackageManifest {
    pub name: String,
    pub version: Version,
    /// Source path relative to the approved input root.
    pub root: String,
    pub dependencies: BTreeMap<String, DependencyRequirement>,
}

/// The owning workspace's declarations and their input-root-relative directory.
pub struct Inheritance<'a> {
    pub directory: &'a str,
    pub manifest_origin: &'a str,
    pub workspace: &'a Workspace,
}

impl Manifest {
    /// Parses bounded TOML, preserving parser byte ranges in diagnostics.
    ///
    /// Returns an error for unknown fields, invalid versions, missing package and
    /// workspace tables, or cancellation. Normalization checks dependency semantics.
    pub fn parse(
        origin: &str,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        cancel.check()?;
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(PackageError::input(origin, "manifest exceeds byte limit"));
        }
        let manifest = from_str::<Self>(text).map_err(|error| PackageError::Input {
            origin: origin.into(),
            range: error.span(),
            message: error.message().into(),
        })?;
        manifest.validate(origin)?;
        manifest.validate_declaration_imports(origin, cancel)?;
        cancel.check()?;
        Ok(manifest)
    }

    fn validate_declaration_imports(
        &self,
        origin: &str,
        cancel: &CancellationToken,
    ) -> Result<(), PackageError> {
        for (importer, aliases) in &self.declaration_imports {
            cancel.check()?;
            if importer.is_empty() {
                return Err(PackageError::input(
                    origin,
                    "declaration_imports: empty importer package ID",
                ));
            }
            for (alias, target) in aliases {
                cancel.check()?;
                if !is_package_alias(alias) {
                    return Err(PackageError::input(
                        origin,
                        format!(
                            "declaration_imports for {importer:?}: invalid dependency alias {alias:?}"
                        ),
                    ));
                }
                if target.is_empty() {
                    return Err(PackageError::input(
                        origin,
                        format!(
                            "declaration_imports for {importer:?}: empty package ID for {alias:?}"
                        ),
                    ));
                }
            }
        }
        Ok(())
    }
}

fn default_root() -> String {
    DEFAULT_ROOT.into()
}

#[cfg(test)]
mod declaration_import_tests {
    use super::Manifest;
    use kagari_base::cancellation::CancellationToken;
    use rstest::rstest;

    #[rstest]
    #[case::empty_importer("[declaration_imports.'']", "empty importer package ID")]
    #[case::empty_target("[declaration_imports.owner]\napi = ''", "empty package ID")]
    #[case::reserved_alias(
        "[declaration_imports.owner]\nself = 'api'",
        "invalid dependency alias"
    )]
    fn invalid_declaration_imports(#[case] table: &str, #[case] expected: &str) {
        let manifest = format!("[workspace]\n{table}");
        let error =
            Manifest::parse("Kagari.toml", &manifest, &CancellationToken::default()).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}
