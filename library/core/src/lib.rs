//! Authored foundation resources, grouped by canonical Kagari package.

use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_source::{
    library_source::{LibrarySource, ModuleSource, PackageSource},
    source::SourceFile,
    source_database::{SourceAssembly, SourceAssemblyError, SourceSnapshot},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

pub const CORE_PACKAGE_ID: &str = "kagari-core";
pub const ALLOC_PACKAGE_ID: &str = "kagari-alloc";

macro_rules! module {
    ($package:literal, $name:literal) => {
        ModuleSource {
            path: &[$name],
            uri: concat!("kagari-core:///", $package, "/", $name, ".kgr"),
            text: include_str!(concat!("../", $package, "/", $name, ".kgr")),
        }
    };
}

pub const LIBRARY: LibrarySource = LibrarySource {
    packages: &[
        PackageSource {
            id: CORE_PACKAGE_ID,
            alias: Some("core"),
            ordinary_modules: &[
                module!("core", "cmp"),
                module!("core", "option"),
                module!("core", "panic"),
                module!("core", "convert"),
                module!("core", "default"),
                module!("core", "ops"),
                module!("core", "result"),
                module!("core", "future"),
                module!("core", "fmt"),
                module!("core", "iter"),
                module!("core", "hash"),
                module!("core", "str"),
                module!("core", "array"),
                module!("core", "char"),
                module!("core", "num"),
                module!("core", "task"),
            ],
            offered_prelude: None,
        },
        PackageSource {
            id: ALLOC_PACKAGE_ID,
            alias: Some("alloc"),
            ordinary_modules: &[module!("alloc", "string"), module!("alloc", "buffer")],
            offered_prelude: None,
        },
    ],
};

static FOUNDATION: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| {
    LIBRARY
        .documents()
        .expect("valid bundled library documents")
});
static ALIASES: LazyLock<BTreeMap<String, PackageId>> = LazyLock::new(|| LIBRARY.aliases());

/// Shared foundation documents with stable process-local source identities.
pub fn packaged_modules() -> &'static [Arc<SourceFile>] {
    &FOUNDATION
}

/// Adds the required foundation documents and `core`/`alloc` aliases to an assembly.
pub fn add_foundation(assembly: &mut SourceAssembly) {
    assembly
        .add_files(packaged_modules().iter().cloned())
        .add_common_aliases(&ALIASES);
}

/// The normal source-analysis input always includes the foundation.
pub fn include_foundation(
    source: SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<SourceSnapshot, SourceAssemblyError> {
    let mut assembly = source.assembly();
    add_foundation(&mut assembly);
    assembly.finish(cancel)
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
        for (alias, package) in ALIASES.iter() {
            field("alias");
            field(alias);
            field(package.as_str());
        }
        let mut path = String::new();
        for source in packaged_modules() {
            let module = source.module_identity();
            field("module");
            field(module.package().as_str());
            path.clear();
            for (index, segment) in module.segments().enumerate() {
                if index != 0 {
                    path.push_str("::");
                }
                path.push_str(segment);
            }
            field(&path);
            field(source.text());
        }
        hash.finalize().to_hex().to_string()
    });
    &FINGERPRINT
}
