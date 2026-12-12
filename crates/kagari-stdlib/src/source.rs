//! Native module registration shared by image generation and portable installation.
use crate::{collections, json, math, namespaces, portable::InstallationOptions, random};
use kagari_base::identity::ModuleIdentity;
use kagari_runtime::native::bundled::{Binding, NativeModule, StorageBinding};

/// Unsealed Std registrations. Only the independently checked declarations
/// authorize the adapters and storage layouts in this inventory.
#[derive(Default)]
pub struct Inventory {
    pub adapters: Vec<(ModuleIdentity, Vec<Binding>)>,
    pub storage: Vec<StorageBinding>,
}

impl Inventory {
    fn register(&mut self, path: &str, register: impl FnOnce(&mut NativeModule)) {
        let owner = namespaces::module("std", path).expect("bundled Std module path fits");
        let mut module = NativeModule::new();
        register(&mut module);
        let (bindings, storage) = module.into_parts();
        self.adapters.push((owner, bindings));
        self.storage.extend(storage);
    }
}

/// Collect each selected module once, including its storage and installation options.
pub fn inventory(options: InstallationOptions) -> Inventory {
    let mut modules = Inventory::default();
    modules.register("collections", collections::register);
    modules.register("json", |m| json::register(m, options.json));
    modules.register("math", math::register);
    modules.register("random", random::register);
    if let Some(output) = options.output {
        modules.register("io", |m| m.extend(output));
    }
    modules
}
