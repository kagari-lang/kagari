//! Runtime-checked contracts used to compose independent SDK providers.
use std::{any::TypeId, collections::BTreeMap, future::Future, pin::Pin, sync::Arc};

use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_exec::declarations::{
    TypeDef,
    collection::CollectionDemand,
    host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle, host_value_policy},
    reference::ReferenceAccess,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind},
};

use crate::{
    api::engine::registration::InstallError,
    host::{HostFault, HostType, binding::matches_sdk_declaration},
    native::{
        binding::{
            BoundThunk, NativeInvoker, ResultEncoding,
            carrier::{Output, Parameters},
            host::{HostAdapter, HostFn},
            storage::{Carrier, NativeStorageFault, StorageType, StorageUse},
        },
        managed::{NativeIdentity, native_type},
        shared::collections::{ViewPayload, ViewStorage},
    },
    vm::{
        conversion::{
            derive::{DerivedSchemas, RecordDefinition, RecordRegistration},
            schema::RecordIdentity,
        },
        driver,
    },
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
    pub(super) signature: Signature,
    pub(super) receiver: Option<ReferenceAccess>,
    pub(crate) host: Option<HostParameters>,
    pub(super) invoker: NativeInvoker,
    pub(super) encoding: ResultEncoding,
    pub(crate) values: ValueUses,
}

/// Rust identities erased from the script signature, including structural leaves.
#[derive(Default)]
pub(crate) struct ValueUses {
    pub(crate) storage: Vec<StorageUse>,
    pub(crate) records: Vec<(DefinitionId, RecordIdentity)>,
}

#[derive(Default)]
pub(crate) struct ContextUses {
    pub(crate) values: ValueUses,
    pub(crate) hosts: Vec<(DefinitionId, TypeId)>,
}

pub(crate) enum HostInputs {
    Loans {
        method: bool,
        payloads: Vec<(usize, TypeId)>,
    },
    Retained(Vec<(DefinitionId, TypeId)>),
}

pub(crate) struct HostParameters {
    pub(crate) inputs: HostInputs,
    policy: HostCallPolicy,
}

impl Callback {
    pub(super) fn host(
        signature: Signature,
        passing: Vec<HostPassingStyle>,
        inputs: HostInputs,
        values: ValueUses,
        thunk: Arc<BoundThunk>,
    ) -> Self {
        Self {
            signature,
            receiver: None,
            invoker: NativeInvoker::HostHandles(HostAdapter::Bound(thunk)),
            encoding: ResultEncoding::Direct,
            values,
            host: Some(HostParameters {
                inputs,
                policy: host_value_policy(passing),
            }),
        }
    }

    /// The complete Host passing and effects contract, including the receiver.
    pub fn host_policy(&self) -> Option<&HostCallPolicy> {
        self.host.as_ref().map(|method| &method.policy)
    }

    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Return the output only for an exact Core Future with one type argument.
    pub fn future_output(&self) -> Option<&Ty> {
        driver::future_output(&self.signature.result)
    }

    pub fn receiver(&self) -> Option<ReferenceAccess> {
        self.receiver
    }
}

/// Owned host work that publishes its result through a detached completion.
pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// The executor selected by this installation, outside the script contract.
pub type AsyncSpawner = Arc<dyn Fn(BoxFuture) + Send + Sync + 'static>;

/// A cold callback whose Rust future is run by the installed spawner.
pub enum Async {}

/// A cold callback that hands a completion endpoint to a host producer.
pub enum Pending {}

/// A call-scoped actor loan injected before the script arguments, after an
/// optional cancellation token. Use `ActorData<&T>` or `ActorData<&mut T>`.
pub struct ActorData<T>(pub T);

/// An ordinary closure whose borrowed inputs cannot escape the call.
pub enum Plain {}

/// An explicit checked context operation.
pub enum Context {}

/// A callback borrowing one installed Native or Host receiver.
pub enum Method {}

/// A Runtime-checked callback accepting closed, inferable carriers.
pub trait IntoCallback<Mode, Shape>: Send + Sync + 'static {
    /// Local declaration name for method registration, not proof of identity.
    fn receiver_name(&self) -> Option<&'static str> {
        None
    }

    /// Resolve owned records and Native payloads against this installation.
    fn prepare(self, resolve: &ProviderIndex) -> Option<Callback>;
}

/// A staged record graph. Type identities and definitions cannot be replaced
/// between projection of the provider declaration and installation.
pub struct RecordContract {
    pub(crate) root: DefinitionId,
    pub(crate) carrier: TypeId,
    pub(crate) derived: DerivedSchemas,
}

impl RecordContract {
    /// Resolve a complete derived schema relative to an independently selected owner.
    pub fn prepare<T: RecordDefinition>(
        owner: &DefinitionId,
        index: &ProviderIndex,
    ) -> Result<Self, InstallError> {
        let kind = T::KIND.identity();
        let root = owner
            .child(kind, T::NAME, 0)
            .map_err(|_| InstallError::RecordSchema(owner.clone()))?;
        Ok(Self {
            carrier: TypeId::of::<T>(),
            derived: RecordRegistration::prepare::<T>(&root, index)?,
            root,
        })
    }

    /// Inspect the exact staged declarations without rerunning a user derive.
    pub fn declarations(&self) -> impl Iterator<Item = (&DefinitionId, TypeId, &TypeDef)> {
        self.derived
            .records
            .iter()
            .map(|(id, carrier, definition)| (id, *carrier, definition))
    }

    /// Inspect the script operations required by all fields in the staged graph.
    pub fn collection_demands(&self) -> &[CollectionDemand] {
        &self.derived.demands
    }
}

/// Installation-local type evidence for callback preparation. A record schema
/// and an opaque payload are distinct even when the Rust carrier is the same.
#[derive(Default)]
pub struct ProviderIndex {
    async_spawner: Option<AsyncSpawner>,
    values: BTreeMap<TypeId, DefinitionId>,
    detached: BTreeMap<DefinitionId, bool>,
    natives: BTreeMap<TypeId, Ty>,
    views: BTreeMap<ModuleIdentity, BTreeMap<TypeId, Ty>>,
    storage: BTreeMap<DefinitionId, Carrier>,
    hosts: BTreeMap<TypeId, Ty>,
    collection_targets: BTreeMap<&'static str, DefinitionId>,
}

impl ProviderIndex {
    /// Supply the host executor before any async callback is prepared.
    pub fn set_async_spawner(&mut self, spawner: AsyncSpawner) {
        self.async_spawner = Some(spawner);
    }

    /// Check availability without giving the SDK a handle to the executor.
    pub fn has_async_spawner(&self) -> bool {
        self.async_spawner().is_some()
    }

    pub(crate) fn async_spawner(&self) -> Option<&AsyncSpawner> {
        self.async_spawner.as_ref()
    }

    /// Associate an installed collection's public path with its declaring owner.
    pub fn register_collection(&mut self, path: &'static str, target: DefinitionId) {
        self.collection_targets.insert(path, target);
    }

    pub(crate) fn collection(&self, path: &str) -> Option<&DefinitionId> {
        self.collection_targets.get(path)
    }

    pub fn insert(&mut self, contract: &RecordContract) -> Result<(), InstallError> {
        let mut staged = Vec::new();
        for (id, key, _) in contract.declarations() {
            let detached = contract.derived.detached.contains(id);
            match (self.values.get(&key), self.detached.get(id)) {
                (None, None) => staged.push((id, key, detached)),
                (Some(previous), Some(eligible)) if previous == id && *eligible == detached => {}
                _ => return Err(InstallError::RecordSchema(id.clone())),
            }
        }
        // A record's eligibility covers its whole graph. Publish only after
        // every dependency has passed the installation's identity checks.
        for (id, key, detached) in staged {
            self.values.insert(key, id.clone());
            self.detached.insert(id.clone(), detached);
        }
        Ok(())
    }

    /// Resolve a Native carrier to one exact provider declaration. Reject a
    /// mismatched target or a second owner for the same Rust payload type.
    /// Storage registration and link admission remain independent checks.
    #[allow(
        private_bounds,
        reason = "only Runtime defines eligible Native storage"
    )]
    pub fn insert_native<T: StorageType>(&mut self, id: &DefinitionId) -> Result<(), InstallError> {
        self.insert_storage(id, Carrier::of::<T>(), native_type::<T>(id))
    }

    pub(in crate::native) fn insert_view(
        &mut self,
        view: ViewStorage,
        id: &DefinitionId,
    ) -> Result<(), InstallError> {
        self.insert_storage(id, Carrier::View(view.carrier()), view.ty(id))
    }

    fn insert_storage(
        &mut self,
        id: &DefinitionId,
        carrier: Carrier,
        ty: Option<Ty>,
    ) -> Result<(), InstallError> {
        let mismatch = || InstallError::NativeStorage {
            declaration: id.clone(),
            source: NativeStorageFault::Mismatch,
        };
        let ty = ty.ok_or_else(mismatch)?;
        if self.storage.get(id).is_some_and(|prior| *prior != carrier) {
            return Err(mismatch());
        }
        let reverse = match carrier {
            Carrier::Native(_) | Carrier::Snapshot(_) => &mut self.natives,
            Carrier::View(_) => self.views.entry(id.module().clone()).or_default(),
        };
        let key = carrier.rust_type();
        if reverse.get(&key).is_some_and(|previous| previous != &ty) {
            return Err(mismatch());
        }
        self.storage.insert(id.clone(), carrier);
        reverse.insert(key, ty);
        Ok(())
    }

    /// Index a Host payload independently of any Value or Native representation.
    /// The installed schema also checks the Rust payload during binding.
    pub fn insert_host<T: HostType>(&mut self, id: &DefinitionId) -> Result<(), InstallError> {
        let key = TypeId::of::<T>();
        let ty = Ty::host(id.clone());
        if !matches_sdk_declaration::<T>(id)
            || self.hosts.get(&key).is_some_and(|previous| previous != &ty)
        {
            return Err(InstallError::Host {
                declaration: id.clone(),
                source: HostFault::SchemaMismatch,
            });
        }
        self.hosts.insert(key, ty);
        Ok(())
    }

    /// Whether the exact installed declaration retains an immutable snapshot.
    pub fn is_snapshot(&self, id: &DefinitionId) -> bool {
        matches!(self.storage.get(id), Some(Carrier::Snapshot(_)))
    }

    pub(crate) fn view<V: ViewPayload>(&self, owner: &ModuleIdentity) -> Option<Ty> {
        self.views.get(owner)?.get(&TypeId::of::<V>()).cloned()
    }

    pub(crate) fn detached(&self, id: &DefinitionId) -> bool {
        self.detached.get(id) == Some(&true)
    }

    pub(crate) fn host<T: HostType>(&self) -> Option<Ty> {
        self.hosts.get(&TypeId::of::<T>()).cloned()
    }

    /// A nominal target alone does not authorize the Rust storage used by a codec.
    pub(crate) fn native<T: NativeIdentity>(&self, storage: &mut Vec<StorageUse>) -> Option<Ty> {
        let ty = self.native_target::<T>()?;
        storage.push(StorageUse::resolved::<T>(&ty)?);
        Some(ty)
    }

    fn native_target<T: NativeIdentity>(&self) -> Option<Ty> {
        if let Some(ty) = self.natives.get(&TypeId::of::<T>()) {
            return Some(ty.clone());
        }
        let ty = T::exact_type()?;
        let TyKind::NativeObject(target) = ty.kind() else {
            return None;
        };
        // An exact marker cannot impersonate a registered snapshot or a
        // different Native payload just by spelling its script name.
        if self.storage.contains_key(&target.declaration) {
            return None;
        }
        native_type::<T>(&target.declaration).filter(|checked| checked == &ty)
    }

    pub(crate) fn resolve<T: RecordDefinition>(&self) -> Option<Ty> {
        let id = self.values.get(&TypeId::of::<T>())?;
        Some(T::KIND.ty(id.clone()))
    }
}
