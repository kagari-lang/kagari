//! Authored standard library documents and their separately selected Rust implementations.
#[cfg(any(feature = "authored-source", test))]
use crate::io::OutputBindings;
use crate::{collections, json, math, namespaces, portable::JsonLimits, random};
use kagari_base::identity::ModuleIdentity;
use kagari_runtime::native::bundled::{Binding, StorageBinding};

#[cfg(any(feature = "authored-source", test))]
use kagari_std_source::{LIBRARY, OUTPUT};
#[cfg(any(feature = "authored-source", test))]
use std::collections::BTreeMap;

#[cfg(any(feature = "authored-source", test))]
pub struct Module {
    pub identity: ModuleIdentity,
    pub text: &'static str,
    pub bindings: Vec<Binding>,
}

/// Generate adapters for the optional standard providers.
pub(crate) fn bindings(limits: JsonLimits) -> impl Iterator<Item = (ModuleIdentity, Vec<Binding>)> {
    let mut collections = Vec::new();
    collections::source_bindings(&mut collections);
    let mut json = Vec::new();
    json::source_bindings(&mut json, limits);
    let mut math = Vec::new();
    math::source_bindings(&mut math);
    let mut random = Vec::new();
    random::source_bindings(&mut random);
    [
        ("collections", collections),
        ("json", json),
        ("math", math),
        ("random", random),
    ]
    .into_iter()
    .map(|(path, bindings)| (namespaces::module("std", path).unwrap(), bindings))
}

/// Storage inventory shared by offline generation and source-free installation.
pub fn storage() -> Vec<StorageBinding> {
    let mut storage = collections::storage();
    storage.push(random::storage());
    storage
}

/// Attach Rust adapters to the canonical authored inventory.
#[cfg(any(feature = "authored-source", test))]
pub fn modules() -> Vec<Module> {
    let mut bindings: BTreeMap<_, _> = bindings(JsonLimits::default()).collect();
    let modules = LIBRARY
        .modules()
        .map(|(package, module)| {
            let identity = package.identity(module).expect("bundled module path fits");
            Module {
                bindings: bindings.remove(&identity).unwrap_or_default(),
                identity,
                text: module.text,
            }
        })
        .collect();
    assert!(
        bindings.is_empty(),
        "adapter owner missing from authored inventory"
    );
    modules
}

/// Attach the optional I/O declarations to their separately supplied sink bindings.
#[cfg(any(feature = "authored-source", test))]
pub fn output(bindings: OutputBindings) -> Module {
    let (package, module) = OUTPUT.modules().next().expect("I/O document");
    Module {
        identity: package.identity(module).expect("bundled module path fits"),
        text: module.text,
        bindings: Vec::from(bindings),
    }
}
