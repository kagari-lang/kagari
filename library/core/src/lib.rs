//! Authored foundation resources, grouped by canonical Kagari package.

pub const CORE_PACKAGE_ID: &str = "kagari-core";
pub const ALLOC_PACKAGE_ID: &str = "kagari-alloc";

/// Authored sources shipped together for one Kagari package.
pub struct PackageSource {
    pub id: &'static str,
    pub modules: &'static [ModuleSource],
    /// Path inside this package, if the package offers an implicit prelude.
    pub offered_prelude: Option<&'static [&'static str]>,
}

/// One authored module; its package is supplied by the enclosing resource.
pub struct ModuleSource {
    /// Logical path from the package root; an empty path names the root itself.
    pub path: &'static [&'static str],
    /// Original text address, independent of the host's filesystem.
    pub uri: &'static str,
    pub text: &'static str,
}

pub const PACKAGES: &[PackageSource] = &[
    PackageSource {
        id: CORE_PACKAGE_ID,
        modules: CORE_MODULES,
        offered_prelude: None,
    },
    PackageSource {
        id: ALLOC_PACKAGE_ID,
        modules: ALLOC_MODULES,
        offered_prelude: None,
    },
];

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
