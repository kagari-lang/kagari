//! Optional authored standard library, independent of Rust bindings or activation.

use kagari_core_source::{ALLOC_PACKAGE_ID, CORE_PACKAGE_ID};
use kagari_source::library_source::{LibrarySource, ModuleSource, PackageSource};

pub const STD_PACKAGE_ID: &str = "kagari-std";

macro_rules! module {
    ($package:literal, $name:literal) => {
        ModuleSource {
            path: &[$name],
            uri: concat!("kagari-std:///", $package, "/", $name, ".kgr"),
            text: include_str!(concat!("../", $package, "/", $name, ".kgr")),
        }
    };
}

pub const LIBRARY: LibrarySource = LibrarySource {
    packages: &[
        PackageSource {
            id: ALLOC_PACKAGE_ID,
            alias: None,
            ordinary_modules: &[module!("alloc", "string_defaults")],
            offered_prelude: None,
        },
        PackageSource {
            id: CORE_PACKAGE_ID,
            alias: None,
            ordinary_modules: &[
                module!("core", "array"),
                module!("core", "char"),
                module!("core", "num"),
                module!("core", "task"),
            ],
            offered_prelude: None,
        },
        PackageSource {
            id: STD_PACKAGE_ID,
            alias: Some("std"),
            ordinary_modules: &[
                module!("std", "array"),
                module!("std", "char"),
                module!("std", "cmp"),
                module!("std", "collections"),
                module!("std", "convert"),
                module!("std", "default"),
                module!("std", "fmt"),
                module!("std", "future"),
                module!("std", "hash"),
                module!("std", "iter"),
                module!("std", "num"),
                module!("std", "ops"),
                module!("std", "option"),
                module!("std", "result"),
                module!("std", "str"),
                module!("std", "string"),
                module!("std", "task"),
            ],
            offered_prelude: Some(module!("std", "prelude")),
        },
    ],
};

/// Source input for the independently selected host output adapter.
pub const OUTPUT: LibrarySource = LibrarySource {
    packages: &[PackageSource {
        id: STD_PACKAGE_ID,
        alias: None,
        ordinary_modules: &[module!("std", "io")],
        offered_prelude: None,
    }],
};
