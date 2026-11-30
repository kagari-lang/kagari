//! Source-only foundation resources and the official standard import profile.

use blake3::Hasher;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_core_source::{ALLOC_PACKAGE_ID, CORE_PACKAGE_ID, PACKAGES};
use kagari_source::{
    package::{PackageEnvironment, PackageEnvironmentError},
    source::SourceFile,
    source_database::{SourceDatabaseError, SourceSnapshot, normalize_source_name},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};
use thiserror::Error;

const STANDARD_PACKAGE_ID: &str = "std";
const STANDARD_PRELUDE_PATH: &[&str] = &["prelude"];

static FOUNDATION_ALIASES: LazyLock<BTreeMap<String, PackageId>> = LazyLock::new(|| {
    [("core", CORE_PACKAGE_ID), ("alloc", ALLOC_PACKAGE_ID)]
        .map(|(alias, package)| (alias.to_owned(), PackageId(package.to_owned())))
        .into()
});

static FOUNDATION: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| {
    let mut origins = BTreeSet::new();
    let mut owners = BTreeSet::new();
    let mut files = Vec::new();
    for package in PACKAGES {
        for module in package.modules {
            let owner = module_identity(package.id, module.path);
            let uri = normalize_source_name(module.uri).expect("valid packaged source origin");
            assert!(origins.insert(uri.clone()), "duplicate source origin {uri}");
            assert!(
                owners.insert(owner.clone()),
                "duplicate module owner {owner}"
            );
            files.push(Arc::new(
                SourceFile::new_in_module(uri, module.text, owner)
                    .expect("valid packaged source module"),
            ));
        }
    }
    files
});

fn module_identity(package: &str, path: &[&str]) -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId(package.to_owned()),
        path: path
            .iter()
            .map(|component| (*component).to_owned())
            .collect(),
    }
}

/// Shared authored core and alloc documents, with stable source identities.
pub fn packaged_modules() -> &'static [Arc<SourceFile>] {
    &FOUNDATION
}

/// Cannot assemble the packaged foundation into the requested inputs.
#[derive(Debug, Error)]
pub enum LibraryInputError {
    #[error("library source assembly cancelled")]
    Cancelled,
    #[error("invalid library package scope: {0}")]
    Packages(#[from] PackageEnvironmentError),
    #[error("cannot include packaged foundation: {0}")]
    Source(#[from] SourceDatabaseError),
}

/// Adds packaged foundation documents and ordinary `core`/`alloc` aliases.
/// Both library packages have no implicit prelude. Additional modules in those
/// packages are allowed, but cannot replace a packaged module.
///
/// # Errors
/// Returns an error on cancellation, an alias conflict or overlapping module owners.
pub fn include_foundation(
    source: SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<SourceSnapshot, LibraryInputError> {
    let check = || cancel.check().map_err(|_| LibraryInputError::Cancelled);
    check()?;
    let mut importers: BTreeSet<_> = source.packages().scopes().keys().cloned().collect();
    for file in source
        .files()
        .map(Arc::as_ref)
        .chain(packaged_modules().iter().map(Arc::as_ref))
    {
        check()?;
        importers.insert(file.module_identity().package.clone());
    }
    let packages = project_imports(source.packages(), importers, &FOUNDATION_ALIASES, None)?;
    let source = source
        .include_files(packaged_modules().iter().cloned(), cancel)
        .map_err(|error| match error {
            SourceDatabaseError::CaptureCancelled => LibraryInputError::Cancelled,
            error => LibraryInputError::Source(error),
        })?;
    Ok(source.with_packages(packages))
}

/// Canonical identity of the prelude offered by the official standard library.
/// This describes a module, not where to acquire its source or whether to use it.
pub fn standard_prelude() -> ModuleIdentity {
    module_identity(STANDARD_PACKAGE_ID, STANDARD_PRELUDE_PATH)
}

/// Applies the selected standard import profile to the supplied importer packages.
/// The caller must supply the authored standard modules separately. Library scopes
/// retain their own dependencies and do not import the standard prelude implicitly.
///
/// # Errors
/// A conflicting alias or prelude, or an invalid package projection, is rejected.
pub fn with_standard_imports(
    packages: &PackageEnvironment,
    importers: impl IntoIterator<Item = PackageId>,
) -> Result<PackageEnvironment, PackageEnvironmentError> {
    let prelude = standard_prelude();
    let aliases = [(STANDARD_PACKAGE_ID.to_owned(), prelude.package.clone())].into();
    let importers = importers.into_iter().filter(|package| {
        !matches!(
            package.0.as_str(),
            CORE_PACKAGE_ID | ALLOC_PACKAGE_ID | STANDARD_PACKAGE_ID
        )
    });
    project_imports(packages, importers, &aliases, Some(&prelude))
}

fn project_imports(
    packages: &PackageEnvironment,
    importers: impl IntoIterator<Item = PackageId>,
    aliases: &BTreeMap<String, PackageId>,
    prelude: Option<&ModuleIdentity>,
) -> Result<PackageEnvironment, PackageEnvironmentError> {
    let missing = aliases
        .values()
        .filter(|target| packages.scope(target).is_none());
    if missing.clone().next().is_none() {
        return packages.with_import_defaults(importers, aliases, prelude);
    }
    packages
        .with_import_defaults(missing.cloned(), &BTreeMap::new(), None)?
        .with_import_defaults(importers, aliases, prelude)
}

/// Content identity of the packaged foundation and its default import aliases.
/// Independent of source addresses, file IDs and query settings.
pub fn foundation_fingerprint() -> &'static str {
    static FINGERPRINT: LazyLock<String> = LazyLock::new(|| {
        let mut hash = Hasher::new_derive_key("kagari foundation source inputs v1");
        let mut field = |value: &str| {
            hash.update(&(value.len() as u64).to_le_bytes());
            hash.update(value.as_bytes());
        };
        for (alias, package) in FOUNDATION_ALIASES.iter() {
            field("alias");
            field(alias);
            field(&package.0);
        }
        for source in packaged_modules() {
            let module = source.module_identity();
            field("module");
            field(&module.package.0);
            field(&module.path.join("::"));
            field(source.text());
        }
        hash.finalize().to_hex().to_string()
    });
    &FINGERPRINT
}
