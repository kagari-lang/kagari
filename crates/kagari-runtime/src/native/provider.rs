//! Runtime-checked contracts used to compose independent SDK providers.
use std::{any::TypeId, collections::BTreeMap};

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::declarations::{
    TypeDef,
    host::{HostCallPolicy, HostFunctionEffects},
    reference::ReferenceAccess,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind},
};

use crate::{
    api::engine::registration::InstallError,
    native::binding::{
        Operation,
        carrier::{Output, Parameters},
        host::HostFn,
    },
    vm::dto::derive::{DerivedSchemas, DtoDefinition, DtoKind, DtoRegistration},
};

/// Project the same typed Host signature and passing modes checked on install.
pub fn host_callback<N: HostFn>() -> (Signature, HostCallPolicy) {
    let signature = Signature {
        params: <N::Args as Parameters>::types(),
        result: <N::Output as Output>::ty(),
    };
    let policy = HostCallPolicy {
        passing: <N::Args as Parameters>::host_passing()
            .iter()
            .map(|arg| arg.style())
            .collect(),
        effects: HostFunctionEffects {
            may_allocate: N::REENTRANT || matches!(signature.result.kind(), TyKind::Tuple(_)),
            may_trap: true,
            may_call_host_services: true,
            may_mutate_host_state: true,
            ..Default::default()
        },
    };
    (signature, policy)
}

/// Checked closure and inferred declaration. Construction is confined to the
/// Runtime so captures never have access to the VM's argument banks.
pub struct Callback {
    pub(crate) signature: Signature,
    pub(crate) receiver: Option<ReferenceAccess>,
    pub(crate) operation: Operation,
}

impl Callback {
    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    pub fn receiver(&self) -> Option<ReferenceAccess> {
        self.receiver
    }
}

/// An ordinary closure whose borrowed strings cannot escape the call.
pub enum Plain {}

/// An explicit checked context operation.
pub enum Context {}

/// A callback borrowing one managed Native receiver.
pub enum Method {}

/// A Runtime-checked callback accepting closed, inferable carriers.
pub trait IntoCallback<Mode, Shape>: Send + Sync + 'static {
    /// Resolve owned DTOs through the complete installation's type index.
    fn prepare(self, resolve: &DtoIndex) -> Option<Callback>;
}

/// A staged DTO graph. Type identities and definitions cannot be replaced
/// between projection of the provider declaration and installation.
pub struct DtoContract {
    pub(crate) root: DefinitionId,
    pub(crate) carrier: TypeId,
    pub(crate) derived: DerivedSchemas,
}

impl DtoContract {
    /// Resolve a complete derived schema relative to an independently selected owner.
    pub fn prepare<T: DtoDefinition>(owner: &DefinitionId) -> Result<Self, InstallError> {
        let kind = match T::KIND {
            DtoKind::Struct => DefinitionKind::Struct,
            DtoKind::Enum => DefinitionKind::Enum,
        };
        let root = owner
            .child(kind, T::NAME, 0)
            .map_err(|_| InstallError::DtoSchema(owner.clone()))?;
        Ok(Self {
            carrier: TypeId::of::<T>(),
            derived: DtoRegistration::prepare::<T>(&root)?,
            root,
        })
    }

    /// Inspect the exact staged declarations without rerunning a user derive.
    pub fn declarations(&self) -> impl Iterator<Item = (&DefinitionId, TypeId, &TypeDef)> {
        self.derived
            .iter()
            .map(|(id, carrier, definition)| (id, *carrier, definition))
    }
}

/// Closed type evidence for callback preparation. Only a staged DTO contract
/// can add a target, so callers cannot substitute a scalar for a rooted record.
#[derive(Default)]
pub struct DtoIndex(BTreeMap<TypeId, DefinitionId>);

impl DtoIndex {
    pub fn insert(&mut self, contract: &DtoContract) -> Result<(), InstallError> {
        for (id, key, _) in contract.declarations() {
            if self.0.get(&key).is_some_and(|previous| previous != id) {
                return Err(InstallError::DtoSchema(id.clone()));
            }
            self.0.insert(key, id.clone());
        }
        Ok(())
    }

    pub(crate) fn resolve<T: DtoDefinition>(&self) -> Option<Ty> {
        let id = self.0.get(&TypeId::of::<T>())?;
        Some(T::KIND.ty(id.clone()))
    }
}
