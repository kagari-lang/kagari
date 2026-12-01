//! Authored library contributions, independent of selection or runtime installation.

use crate::{source::SourceFile, source_database::normalize_source_name};
use kagari_common::identity::{ModuleIdentity, PackageId};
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
    /// Returns the canonical identity of a module in this contribution.
    pub fn identity(&self, module: &ModuleSource) -> ModuleIdentity {
        ModuleIdentity {
            package: PackageId(self.id.into()),
            path: module.path.iter().map(|part| (*part).into()).collect(),
        }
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
    pub fn offered_preludes(&self) -> impl Iterator<Item = ModuleIdentity> + use<> {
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
                    .map(|alias| (alias.into(), PackageId(package.id.into())))
            })
            .collect()
    }

    /// Returns the offered package aliases whose contributing modules match `has_module`,
    /// independently of whether any prelude is selected.
    pub fn offered_aliases_for(
        &self,
        mut has_module: impl FnMut(&ModuleIdentity) -> bool,
    ) -> BTreeMap<String, PackageId> {
        self.packages
            .iter()
            .filter_map(|package| {
                let alias = package.alias?;
                let offered = package
                    .ordinary_modules
                    .iter()
                    .chain(&package.offered_prelude)
                    .any(|module| has_module(&package.identity(module)));
                offered.then(|| (alias.into(), PackageId(package.id.into())))
            })
            .collect()
    }

    /// Materializes the immutable authored inventory for in-process reuse.
    ///
    /// Panics for invalid or duplicate static resource entries.
    pub fn documents(&self) -> Vec<Arc<SourceFile>> {
        let mut origins = BTreeSet::new();
        let mut owners = BTreeSet::new();
        self.modules()
            .map(|(package, module)| {
                let owner = package.identity(module);
                let name = normalize_source_name(module.uri).expect("valid packaged source origin");
                assert!(
                    origins.insert(name.clone()),
                    "duplicate source origin {name}"
                );
                assert!(
                    owners.insert(owner.clone()),
                    "duplicate module owner {owner}"
                );
                Arc::new(
                    SourceFile::new_in_module(name, module.text, owner)
                        .expect("valid packaged source module"),
                )
            })
            .collect()
    }
}
