//! Native module registration shared by image generation and portable installation.
use crate::{collections, debug, json, math, namespaces, portable::InstallationOptions, random};
use kagari_base::identity::ModuleIdentity;
use kagari_runtime::native::bundled::NativeModule;

/// Collect each selected module once, including its storage and installation options.
/// Only independently checked declarations authorize these registrations.
pub fn inventory(options: InstallationOptions) -> Vec<(ModuleIdentity, NativeModule)> {
    let mut modules = vec![
        module("collections", collections::register),
        module("debug", debug::register),
        module("json", |m| json::register(m, options.json)),
        module("math", math::register),
        module("random", random::register),
    ];
    if let Some(output) = options.output {
        modules.push(module("io", |m| m.extend(output)));
    }
    modules
}

fn module(path: &str, register: impl FnOnce(&mut NativeModule)) -> (ModuleIdentity, NativeModule) {
    let owner = namespaces::module("std", path).expect("bundled Std module path fits");
    let mut module = NativeModule::new();
    register(&mut module);
    (owner, module)
}
