//! Authored standard library documents and their separately selected Rust implementations.
use crate::{collections, io::OutputBindings, math, namespaces};
use kagari_common::identity::ModuleIdentity;
use kagari_runtime::native::bundled::Binding;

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
pub(crate) fn bindings() -> impl Iterator<Item = (ModuleIdentity, Vec<Binding>)> {
    let mut collections = Vec::new();
    collections::source_bindings(&mut collections);
    let mut math = Vec::new();
    math::source_bindings(&mut math);
    [("collections", collections), ("math", math)]
        .into_iter()
        .map(|(path, bindings)| (namespaces::module("std", path).unwrap(), bindings))
}

/// Attach Rust adapters to the canonical authored inventory.
#[cfg(any(feature = "authored-source", test))]
pub fn modules() -> Vec<Module> {
    let mut bindings: BTreeMap<_, _> = bindings().collect();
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

pub(crate) fn output_bindings(bindings: OutputBindings) -> Vec<Binding> {
    bindings
        .into_iter()
        .map(|(name, policy, pending)| {
            let mut binding = Binding::function(name, pending);
            binding.host_policy = Some(policy);
            binding
        })
        .collect()
}

/// Attach the optional I/O declarations to their separately supplied sink bindings.
#[cfg(any(feature = "authored-source", test))]
pub fn output(bindings: OutputBindings) -> Module {
    let (package, module) = OUTPUT.modules().next().expect("I/O document");
    Module {
        identity: package.identity(module).expect("bundled module path fits"),
        text: module.text,
        bindings: output_bindings(bindings),
    }
}
