//! Authored library contributions, independent of selection or runtime installation.

use crate::{source::SourceFile, source_database::normalize_source_name};
use kagari_base::identity::{ModuleIdentity, ModuleIdentityError, PackageId};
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
    /// Raw embedded resource. Use [`packaged_text`] when building its document.
    pub text: &'static str,
}

/// Materialize one embedded library resource with checkout-independent line endings.
///
/// The compiler, image generator and editor share offsets into this exact text.
/// Preserve lone CR, escapes and final newlines. Project and Host sources keep
/// their original bytes and never pass through this boundary.
pub fn packaged_text(resource: &str) -> String {
    resource.replace("\r\n", "\n")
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
                SourceFile::new_in_module(name, packaged_text(module.text), owner).map(Arc::new)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::identity::MAX_IDENTITY_PATH_BYTES;

    #[test]
    fn packaged_documents_normalize_only_physical_crlf() {
        const RAW: &str = "a\r\nβ\n\\r\\n\rZ\r\n";
        let library = LibrarySource {
            packages: &[PackageSource {
                id: "test",
                alias: None,
                ordinary_modules: &[ModuleSource {
                    path: &["sample"],
                    uri: "mem://sample",
                    text: RAW,
                }],
                offered_prelude: None,
            }],
        };
        let documents = library.documents().unwrap();
        assert_eq!(documents[0].text(), "a\nβ\n\\r\\n\rZ\n");
        assert_eq!(SourceFile::new("project.kgr", RAW).text(), RAW);
    }

    #[test]
    fn documents_reject_an_unrepresentable_prelude() {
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
            library.offered_preludes().next(),
            Some(Err(ModuleIdentityError::PathByteLimit))
        );
        assert!(matches!(
            library.documents(),
            Err(ModuleIdentityError::PathByteLimit)
        ));
    }
}
