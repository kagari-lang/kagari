//! Adapter inventory and verified image installation for bundled providers.
pub mod collections;
mod core;
mod image;
pub mod installation;
pub mod scalars;

#[doc(hidden)]
pub use crate::kernel::bundled::{CompactBinding, CompactProviders};

use self::core::{bindings as core_adapters, identity::trait_id};
use crate::native::{
    assembly::authoring::PendingBinding, binding::NativeResult, catalog::DeclarationCatalog,
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::declarations::host::HostCallPolicy;
use kagari_types::{
    declaration::FnSignatureCore,
    language::operation::NativeCallableRequirement,
    ty::{NominalTy, Ty},
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Function(String),
    Method { header: String, method: String },
}

pub type Requirements = Box<
    dyn FnOnce(
        &FnSignatureCore,
        &DeclarationCatalog,
    ) -> NativeResult<Vec<NativeCallableRequirement>>,
>;

pub struct Binding {
    pub target: Target,
    pub pending: PendingBinding,
    pub requirements: Option<Requirements>,
    pub host_policy: Option<HostCallPolicy>,
    pub compact: Option<CompactBinding>,
}

impl Binding {
    pub fn function(name: impl Into<String>, pending: PendingBinding) -> Self {
        Self::new(Target::Function(name.into()), pending)
    }

    pub fn method(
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
            compact: None,
        }
    }

    pub fn with_compact(mut self, compact: CompactBinding) -> Self {
        self.compact = Some(compact);
        self
    }

    pub fn with_requirements(
        mut self,
        configure: impl FnOnce(
            &FnSignatureCore,
            &DeclarationCatalog,
        ) -> NativeResult<Vec<NativeCallableRequirement>>
        + 'static,
    ) -> Self {
        self.requirements = Some(Box::new(configure));
        self
    }
}

/// Describe ordered calls to the canonical PartialEq member selected by the catalog.
pub fn partial_eq_requirements(
    catalog: &DeclarationCatalog,
    receivers: Vec<Ty>,
) -> NativeResult<Vec<NativeCallableRequirement>> {
    let equal = catalog.checked_trait_reference(&trait_id("PartialEq"))?;
    let member = equal.method("eq")?;
    let interface = NominalTy {
        declaration: equal.id(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    Ok(receivers
        .into_iter()
        .map(|receiver| NativeCallableRequirement {
            receiver,
            interface: interface.clone(),
            member: member.clone(),
            arguments: vec![],
        })
        .collect())
}

/// Adapter selectors for the offline Core image generator. Does not install bindings.
#[doc(hidden)]
pub fn core_bindings() -> impl Iterator<Item = (ModuleIdentity, Vec<Binding>)> {
    core_adapters()
}
