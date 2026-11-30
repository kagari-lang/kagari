//! Authored standard library documents and their separately selected Rust implementations.
use crate::{
    foundation::{arrays, character, comparison, numeric, string, tasks},
    io, namespaces,
};
use kagari_common::identity::{ModuleIdentity, metadata::DefinitionMetadata};
use kagari_runtime::native::{
    assembly::authoring::PendingBinding, binding::NativeResult, catalog::DeclarationCatalog,
};
use kagari_types::declaration::{
    FnDecl, host::HostCallPolicy, requirement::NativeCallableRequirement,
};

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

impl Module {
    fn new(package: &str, name: &str, text: &'static str) -> Self {
        Self {
            identity: namespaces::module(package, name),
            text,
            bindings: Vec::new(),
        }
    }

    fn with_bindings(mut self, populate: impl FnOnce(&mut Vec<Binding>)) -> Self {
        populate(&mut self.bindings);
        self
    }
}

/// Native standard providers and their ordinary source facades. I/O is separate.
pub fn modules() -> Vec<Module> {
    macro_rules! module {
        ($package:literal, $name:literal) => {
            Module::new(
                $package,
                $name,
                include_str!(concat!("../declarations/", $package, "/", $name, ".kgr")),
            )
        };
    }
    vec![
        module!("alloc", "string_defaults").with_bindings(string::source_default),
        module!("core", "array").with_bindings(arrays::source_bindings),
        module!("core", "char").with_bindings(character::source_bindings),
        module!("core", "num").with_bindings(numeric::source_bindings),
        Module::new("core", "task", tasks::SOURCE).with_bindings(task_bindings),
        module!("std", "array"),
        module!("std", "char"),
        module!("std", "cmp"),
        module!("std", "collections").with_bindings(comparison::source_bindings),
        module!("std", "convert"),
        module!("std", "default"),
        module!("std", "fmt"),
        module!("std", "future"),
        module!("std", "hash"),
        module!("std", "iter"),
        module!("std", "num"),
        module!("std", "ops"),
        module!("std", "option"),
        module!("std", "prelude"),
        module!("std", "result"),
        module!("std", "str"),
        module!("std", "string").with_bindings(string::source_bindings),
        module!("std", "task"),
    ]
}

fn task_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend([
        Binding::function("join", tasks::join_binding(false)),
        Binding::function("try_join", tasks::join_binding(true)),
        Binding::method("impl TaskScope", "spawn", tasks::spawn_binding()),
        Binding::method("impl<T> Task<T>", "cancel", tasks::cancel_binding()),
    ]);
}

/// Attach the optional I/O declarations to their separately supplied sink bindings.
pub fn output(bindings: [(&'static str, HostCallPolicy, PendingBinding); 2]) -> Module {
    Module::new("std", "io", io::SOURCE).with_bindings(|registered| {
        registered.extend(bindings.map(|(name, policy, pending)| {
            let mut binding = Binding::function(name, pending);
            binding.host_policy = Some(policy);
            binding
        }));
    })
}
