//! Optional authored standard library, independent of Rust bindings or activation.

use kagari_base::identity::{ModuleIdentity, PackageId};
use kagari_source::{
    library_source::{LibrarySource, ModuleSource, PackageSource},
    package::DependencyAliases,
    source::SourceFile,
    source_database::SourceAssembly,
};
use std::{
    collections::BTreeSet,
    sync::{Arc, LazyLock},
};

pub mod profile;

pub const STD_PACKAGE_ID: &str = "kagari-std";

macro_rules! module {
    ($package:literal, $first:literal $(, $rest:literal)*) => {
        ModuleSource {
            path: &[$first $(, $rest)*],
            uri: concat!("kagari-std:///", $package, "/", $first $(, "/", $rest)*, ".kgr"),
            text: include_str!(concat!("../", $package, "/", $first $(, "/", $rest)*, ".kgr")),
        }
    };
}

/// Compose only the implementation imports and names available in this installation.
pub const fn prelude(collections: bool, math: bool) -> &'static str {
    match (collections, math) {
        #[cfg(feature = "collections")]
        (true, false) => concat!(
            include_str!("../std/prelude.kgr"),
            "\n",
            include_str!("prelude-collections.kgr")
        ),
        #[cfg(feature = "math")]
        (false, true) => concat!(
            include_str!("../std/prelude.kgr"),
            "\n",
            include_str!("prelude-math.kgr")
        ),
        #[cfg(all(feature = "collections", feature = "math"))]
        (true, true) => concat!(
            include_str!("../std/prelude.kgr"),
            "\n",
            include_str!("prelude-collections.kgr"),
            "\n",
            include_str!("prelude-math.kgr")
        ),
        _ => include_str!("../std/prelude.kgr"),
    }
}

pub const LIBRARY: LibrarySource = LibrarySource {
    packages: &[PackageSource {
        id: STD_PACKAGE_ID,
        alias: Some("std"),
        ordinary_modules: &[
            module!("std", "array"),
            #[cfg(feature = "bytes")]
            module!("std", "base64"),
            #[cfg(feature = "bytes")]
            module!("std", "binary"),
            #[cfg(feature = "bytes")]
            module!("std", "bytes"),
            module!("std", "char"),
            module!("std", "cmp"),
            #[cfg(feature = "collections")]
            module!("std", "collections"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "bit_set"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "btree"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "btree", "map"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "btree", "set"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "comparison"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "formatting"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "hash"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "hash", "map"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "hash", "ordered"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "hash", "ordered", "map"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "hash", "ordered", "set"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "hash", "set"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "heap"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "sequence"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "sequence", "deque"),
            #[cfg(feature = "collections")]
            module!("std", "collections", "sequence", "vec"),
            module!("std", "convert"),
            #[cfg(feature = "debug")]
            module!("std", "debug"),
            module!("std", "default"),
            #[cfg(feature = "digest")]
            module!("std", "digest"),
            module!("std", "fmt"),
            module!("std", "future"),
            module!("std", "hash"),
            #[cfg(feature = "bytes")]
            module!("std", "hex"),
            module!("std", "iter"),
            #[cfg(feature = "json")]
            module!("std", "json"),
            #[cfg(feature = "log")]
            module!("std", "log"),
            #[cfg(feature = "math")]
            module!("std", "math"),
            #[cfg(feature = "math")]
            module!("std", "math", "f32"),
            #[cfg(feature = "math")]
            module!("std", "math", "f64"),
            module!("std", "num"),
            module!("std", "ops"),
            module!("std", "option"),
            #[cfg(feature = "random")]
            module!("std", "random"),
            module!("std", "result"),
            module!("std", "str"),
            module!("std", "string"),
            module!("std", "task"),
            #[cfg(feature = "time")]
            module!("std", "time"),
        ],
        offered_prelude: Some(ModuleSource {
            text: prelude(cfg!(feature = "collections"), cfg!(feature = "math")),
            ..module!("std", "prelude")
        }),
    }],
};

/// Source input for the independently selected host output adapter.
pub const OUTPUT: LibrarySource = LibrarySource {
    packages: &[PackageSource {
        id: STD_PACKAGE_ID,
        alias: None,
        ordinary_modules: &[
            #[cfg(feature = "io")]
            module!("std", "io"),
        ],
        offered_prelude: None,
    }],
};

static STANDARD: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| {
    LIBRARY
        .documents()
        .expect("valid bundled library documents")
});
static OUTPUT_DOCUMENTS: LazyLock<Vec<Arc<SourceFile>>> =
    LazyLock::new(|| OUTPUT.documents().expect("valid bundled I/O document"));
static ALIASES: LazyLock<DependencyAliases> = LazyLock::new(|| LIBRARY.aliases().into());
static PRELUDE: LazyLock<ModuleIdentity> = LazyLock::new(|| {
    LIBRARY
        .offered_preludes()
        .next()
        .expect("standard library offers one prelude")
        .expect("valid bundled prelude path")
});

/// Shared standard library documents with stable process-local source identities.
pub fn packaged_modules() -> &'static [Arc<SourceFile>] {
    &STANDARD
}

/// Shared optional I/O adapter documents with stable process-local source identities.
pub fn output_modules() -> &'static [Arc<SourceFile>] {
    &OUTPUT_DOCUMENTS
}

/// Adds the standard library's default `std` alias and prelude only to `recipients`,
/// assuming the standard library documents are already present in the assembly.
pub fn add_standard_defaults<'a>(
    assembly: &mut SourceAssembly,
    recipients: impl IntoIterator<Item = &'a PackageId>,
) {
    let recipients: BTreeSet<_> = recipients.into_iter().cloned().collect();
    if !recipients.is_empty() {
        // A local dependency may own the name `std`. Its presence does
        // not change the contents of the installed implicit prelude.
        let defaults: Vec<_> = recipients
            .iter()
            .filter(|id| {
                assembly
                    .input_packages()
                    .scope(id)
                    .is_none_or(|scope| !scope.dependency_aliases.contains_key("std"))
            })
            .collect();
        assembly
            .add_aliases(defaults, ALIASES.clone())
            .add_prelude(&recipients, &PRELUDE);
    }
}

/// Adds the optional standard library documents and applies its default `std` alias
/// and prelude only to `recipients`.
pub fn add_standard<'a>(
    assembly: &mut SourceAssembly,
    recipients: impl IntoIterator<Item = &'a PackageId>,
) {
    assembly.add_files(packaged_modules().iter().cloned());
    add_standard_defaults(assembly, recipients);
}

#[cfg(all(
    test,
    feature = "collections",
    feature = "math",
    feature = "json",
    feature = "io"
))]
mod tests {
    use super::{LIBRARY, OUTPUT, STD_PACKAGE_ID};

    #[test]
    fn standard_sources_only_own_the_standard_package() {
        let modules: Vec<_> = LIBRARY.modules().chain(OUTPUT.modules()).collect();
        assert!(
            modules
                .iter()
                .all(|(package, _)| package.id == STD_PACKAGE_ID)
        );
        for path in ["math", "collections", "json", "prelude", "io"] {
            assert!(modules.iter().any(|(_, module)| module.path == [path]));
        }
    }
}
