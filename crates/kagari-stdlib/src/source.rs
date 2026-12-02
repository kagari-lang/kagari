//! Authored standard library documents and their separately selected Rust implementations.
use crate::{
    foundation::{arrays, character, comparison, numeric, string, tasks},
    io::OutputBindings,
    namespaces,
};
use kagari_common::identity::{ModuleIdentity, metadata::DefinitionMetadata};
use kagari_runtime::native::{
    assembly::authoring::PendingBinding, binding::NativeResult, catalog::DeclarationCatalog,
};
use kagari_types::declaration::{
    FnDecl, host::HostCallPolicy, requirement::NativeCallableRequirement,
};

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

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Function(String),
    Method { header: String, method: String },
}

pub type Requirements = Box<
    dyn FnOnce(
        &DefinitionMetadata<FnDecl>,
        &DeclarationCatalog,
    ) -> NativeResult<DefinitionMetadata<Vec<NativeCallableRequirement>>>,
>;

pub struct Binding {
    pub target: Target,
    pub pending: PendingBinding,
    pub requirements: Option<Requirements>,
    pub host_policy: Option<HostCallPolicy>,
}

impl Binding {
    pub(crate) fn function(name: impl Into<String>, pending: PendingBinding) -> Self {
        Self::new(Target::Function(name.into()), pending)
    }

    pub(crate) fn method(
        header: impl Into<String>,
        name: impl Into<String>,
        pending: PendingBinding,
    ) -> Self {
        Self::new(
            Target::Method {
                header: header.into(),
                method: name.into(),
            },
            pending,
        )
    }

    fn new(target: Target, pending: PendingBinding) -> Self {
        Self {
            target,
            pending,
            requirements: None,
            host_policy: None,
        }
    }

    pub(crate) fn with_requirements(
        mut self,
        configure: impl FnOnce(
            &DefinitionMetadata<FnDecl>,
            &DeclarationCatalog,
        )
            -> NativeResult<DefinitionMetadata<Vec<NativeCallableRequirement>>>
        + 'static,
    ) -> Self {
        self.requirements = Some(Box::new(configure));
        self
    }
}

/// The runtime owns only adapters. The checked image owns its provider inventory.
pub(crate) fn bindings() -> impl Iterator<Item = (ModuleIdentity, Vec<Binding>)> {
    type Populate = fn(&mut Vec<Binding>);
    let owners: [(_, _, Populate); 7] = [
        ("alloc", "string_defaults", string::source_default),
        ("core", "array", arrays::source_bindings),
        ("core", "char", character::source_bindings),
        ("core", "num", numeric::source_bindings),
        ("core", "task", task_bindings),
        ("std", "collections", comparison::source_bindings),
        ("std", "string", string::source_bindings),
    ];
    owners.into_iter().map(|(package, path, populate)| {
        let mut bindings = Vec::new();
        populate(&mut bindings);
        (
            namespaces::module(package, path).expect("bundled adapter module path fits"),
            bindings,
        )
    })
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

fn task_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend([
        Binding::function("join", tasks::join_binding(false)),
        Binding::function("try_join", tasks::join_binding(true)),
        Binding::method("impl TaskScope", "spawn", tasks::spawn_binding()),
        Binding::method("impl<T> Task<T>", "cancel", tasks::cancel_binding()),
    ]);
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
