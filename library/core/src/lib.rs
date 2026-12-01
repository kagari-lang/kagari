//! Authored foundation resources, grouped by canonical Kagari package.

use blake3::Hasher;
use kagari_common::{cancellation::CancellationToken, identity::PackageId};
use kagari_source::{
    library_source::{LibrarySource, ModuleSource, PackageSource},
    source::SourceFile,
    source_database::{ImportDefaults, SourceAssemblyError, SourceSnapshot},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

pub const CORE_PACKAGE_ID: &str = "kagari-core";
pub const ALLOC_PACKAGE_ID: &str = "kagari-alloc";

pub const LIBRARY: LibrarySource = LibrarySource {
    packages: &[
        PackageSource {
            id: CORE_PACKAGE_ID,
            alias: Some("core"),
            ordinary_modules: CORE_MODULES,
            offered_prelude: None,
        },
        PackageSource {
            id: ALLOC_PACKAGE_ID,
            alias: Some("alloc"),
            ordinary_modules: ALLOC_MODULES,
            offered_prelude: None,
        },
    ],
};

const CORE_MODULES: &[ModuleSource] = &[
    ModuleSource {
        path: &["cmp"],
        uri: "kagari-core:///cmp.kgr",
        text: include_str!("../cmp.kgr"),
    },
    ModuleSource {
        path: &["option"],
        uri: "kagari-core:///option.kgr",
        text: include_str!("../option.kgr"),
    },
    ModuleSource {
        path: &["convert"],
        uri: "kagari-core:///convert.kgr",
        text: include_str!("../convert.kgr"),
    },
    ModuleSource {
        path: &["default"],
        uri: "kagari-core:///default.kgr",
        text: include_str!("../default.kgr"),
    },
    ModuleSource {
        path: &["ops"],
        uri: "kagari-core:///ops.kgr",
        text: include_str!("../ops.kgr"),
    },
    ModuleSource {
        path: &["result"],
        uri: "kagari-core:///result.kgr",
        text: include_str!("../result.kgr"),
    },
    ModuleSource {
        path: &["future"],
        uri: "kagari-core:///future.kgr",
        text: include_str!("../future.kgr"),
    },
    ModuleSource {
        path: &["fmt"],
        uri: "kagari-core:///fmt.kgr",
        text: include_str!("../fmt.kgr"),
    },
    ModuleSource {
        path: &["iter"],
        uri: "kagari-core:///iter.kgr",
        text: include_str!("../iter.kgr"),
    },
    ModuleSource {
        path: &["hash"],
        uri: "kagari-core:///hash.kgr",
        text: include_str!("../hash.kgr"),
    },
    ModuleSource {
        path: &["str"],
        uri: "kagari-core:///str.kgr",
        text: include_str!("../str.kgr"),
    },
];

const ALLOC_MODULES: &[ModuleSource] = &[ModuleSource {
    path: &["string"],
    uri: "kagari-alloc:///string.kgr",
    text: include_str!("../string.kgr"),
}];

static FOUNDATION: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| LIBRARY.documents());
static ALIASES: LazyLock<BTreeMap<String, PackageId>> = LazyLock::new(|| LIBRARY.aliases());

/// Shared foundation documents with stable process-local source identities.
pub fn packaged_modules() -> &'static [Arc<SourceFile>] {
    &FOUNDATION
}

/// Project the required foundation alongside any explicitly selected source contributions.
pub fn assemble<'a>(
    source: SourceSnapshot,
    additional: impl IntoIterator<Item = Arc<SourceFile>>,
    defaults: impl IntoIterator<Item = ImportDefaults<'a>>,
    cancel: &CancellationToken,
) -> Result<SourceSnapshot, SourceAssemblyError> {
    source.assemble(
        packaged_modules().iter().cloned().chain(additional),
        &ALIASES,
        defaults,
        cancel,
    )
}

/// The normal source-analysis input always includes the foundation.
pub fn include_foundation(
    source: SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<SourceSnapshot, SourceAssemblyError> {
    assemble(source, [], [], cancel)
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
