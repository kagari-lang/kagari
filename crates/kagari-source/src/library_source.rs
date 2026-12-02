//! Authored library contributions, independent of selection or runtime installation.

use crate::{source::SourceFile, source_database::normalize_source_name};
use kagari_common::identity::{ModuleIdentity, ModuleIdentityError, PackageId};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Documents and lookup names that a source library can provide.
pub struct LibrarySource {
    pub packages: &'static [PackageSource],
}

/// One library's contribution to a canonical package.
pub struct PackageSource {
    pub id: &'static str,
    pub alias: Option<&'static str>,
    pub ordinary_modules: &'static [ModuleSource],
    pub offered_prelude: Option<ModuleSource>,
}

/// One authored physical module, relative to its owning package.
pub struct ModuleSource {
    pub path: &'static [&'static str],
    pub uri: &'static str,
    pub text: &'static str,
}

impl PackageSource {
    /// Returns the canonical owner, or an error if the path exceeds the byte limit.
    pub fn identity(&self, module: &ModuleSource) -> Result<ModuleIdentity, ModuleIdentityError> {
        ModuleIdentity::new(self.id, module.path)
    }
}

impl LibrarySource {
    /// Visits every authored document once, including any offered prelude.
    pub fn modules(
        &self,
    ) -> impl Iterator<Item = (&'static PackageSource, &'static ModuleSource)> + use<> {
        self.packages.iter().flat_map(|package| {
            package
                .ordinary_modules
                .iter()
                .chain(&package.offered_prelude)
                .map(move |module| (package, module))
        })
    }

    /// Visits the offered prelude identities without selecting any recipients.
    pub fn offered_preludes(
        &self,
    ) -> impl Iterator<Item = Result<ModuleIdentity, ModuleIdentityError>> + use<> {
        self.packages.iter().filter_map(|package| {
            package
                .offered_prelude
                .as_ref()
                .map(|module| package.identity(module))
        })
    }

    /// Returns the offered package aliases independently of prelude selection.
    pub fn aliases(&self) -> BTreeMap<String, PackageId> {
        self.packages
            .iter()
            .filter_map(|package| {
                package
                    .alias
                    .map(|alias| (alias.into(), PackageId::new(package.id)))
            })
            .collect()
    }

    /// Returns the offered package aliases whose contributing modules match `has_module`,
    /// independently of whether any prelude is selected. An unrepresentable owner in
    /// an aliased package fails selection, even if another module matched first.
    pub fn offered_aliases_for(
        &self,
        mut has_module: impl FnMut(&ModuleIdentity) -> bool,
    ) -> Result<BTreeMap<String, PackageId>, ModuleIdentityError> {
        let mut aliases = BTreeMap::new();
        for package in self.packages {
            let Some(alias) = package.alias else { continue };
            let mut offered = false;
            for module in package
                .ordinary_modules
                .iter()
                .chain(&package.offered_prelude)
            {
                let identity = package.identity(module)?;
                offered = offered || has_module(&identity);
            }
            if offered {
                aliases.insert(alias.to_owned(), PackageId::new(package.id));
            }
        }
        Ok(aliases)
    }

    /// Materializes the immutable authored inventory for in-process reuse.
    ///
    /// Returns an error for an unrepresentable or invalid module owner.
    /// Panics for invalid origins or duplicate static resource entries.
    pub fn documents(&self) -> Result<Vec<Arc<SourceFile>>, ModuleIdentityError> {
        let mut origins = BTreeSet::new();
        let mut owners = BTreeSet::new();
        self.modules()
            .map(|(package, module)| {
                let owner = package.identity(module)?;
                let name = normalize_source_name(module.uri).expect("valid packaged source origin");
                assert!(
                    origins.insert(name.clone()),
                    "duplicate source origin {name}"
                );
                assert!(
                    owners.insert(owner.clone()),
                    "duplicate module owner {owner}"
                );
                SourceFile::new_in_module(name, module.text, owner).map(Arc::new)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_common::identity::MAX_IDENTITY_PATH_BYTES;

    #[test]
    fn matching_alias_does_not_hide_an_unrepresentable_prelude() {
        const FULL: &str = match str::from_utf8(&[b'x'; MAX_IDENTITY_PATH_BYTES]) {
            Ok(text) => text,
            Err(_) => unreachable!(),
        };
        let library = LibrarySource {
            packages: &[PackageSource {
                id: "test",
                alias: Some("test"),
                ordinary_modules: &[ModuleSource {
                    path: &[],
                    uri: "mem://root",
                    text: "",
                }],
                offered_prelude: Some(ModuleSource {
                    path: &[FULL, "x"],
                    uri: "mem://prelude",
                    text: "",
                }),
            }],
        };
        assert_eq!(
            library.offered_aliases_for(|_| true),
            Err(ModuleIdentityError::PathByteLimit)
        );
        assert_eq!(
            library.offered_preludes().next(),
            Some(Err(ModuleIdentityError::PathByteLimit))
        );
        assert!(matches!(
            library.documents(),
            Err(ModuleIdentityError::PathByteLimit)
        ));
    }
}
