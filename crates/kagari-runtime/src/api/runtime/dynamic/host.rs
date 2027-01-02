//! Descriptor-selected Host capabilities. Payload types constrain a selected
//! declaration; they never select one or authorize another installation.

use std::{any::Any, fmt, marker::PhantomData, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{Ty, TyKind};

use crate::{
    api::{program::BindError, runtime::Runtime},
    code::Published,
    host::{HostFault, HostHandle, HostSchema},
    vm::{ExecutionError, Fault, TypedRoot, Vm},
};

use super::{Func, StringOutput, ValType, Value, invoke_checked};

pub(crate) fn is_host(program: &Published, ty: &Ty) -> bool {
    let TyKind::Host(host) = ty.kind() else {
        return false;
    };
    program
        .revision
        .host_bindings()
        .and_then(|bindings| bindings.schema_for_declaration(&host.declaration).ok())
        .is_some_and(|schema| schema.ty() == ty)
}

/// An exact installed Host declaration. Valid across compatible publications,
/// not across separate loads, even those using the same Engine.
pub struct DynamicHostTypeId<T> {
    lineage: u64,
    schema: Arc<HostSchema>,
    payload: PhantomData<fn(T) -> T>,
}

impl<T: Any + Send> DynamicHostTypeId<T> {
    pub(in crate::api) fn bind(program: &Published, id: &DefinitionId) -> Result<Self, BindError> {
        let bindings = program
            .revision
            .host_bindings()
            .ok_or(HostFault::MissingSchema)?;
        let schema = bindings.schema_for_declaration(id)?;
        bindings.check_schema::<T>(schema)?;
        Ok(Self {
            lineage: program.revision.code.lineage_id(),
            schema: schema.clone(),
            payload: PhantomData,
        })
    }

    /// Nominal signature descriptor, not a registration capability.
    pub fn ty(&self) -> &Ty {
        self.schema.ty()
    }
}

/// Revocation authority for one generation in one actor. Dropping this token
/// leaves the payload registered until actor shutdown.
pub struct DynamicRegisteredHost(HostHandle);

/// A rooted proxy, not ownership of the registration or of its payload.
#[derive(Clone)]
pub struct DynamicHostRoot(TypedRoot);

impl fmt::Debug for DynamicHostRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicHostRoot")
            .field("ty", self.ty())
            .finish_non_exhaustive()
    }
}

// Stale/foreign tokens are caller errors, not failures of a Host callback.
fn handle_fault(fault: Fault) -> Fault {
    match fault {
        Fault::Host(
            HostFault::StaleHandle | HostFault::ActorMismatch | HostFault::RegistryMismatch,
        ) => Fault::InvalidHandle,
        other => other,
    }
}

impl DynamicHostRoot {
    pub(crate) fn new(vm: &mut Vm, ty: &Ty, root: TypedRoot) -> Result<Self, Fault> {
        vm.check_dynamic_host(&root, ty)?;
        Ok(Self(root))
    }

    /// Exact script type, independent of the registration's current liveness.
    pub fn ty(&self) -> &Ty {
        self.0.ty()
    }

    pub(crate) fn checked_root(&self, vm: &mut Vm) -> Result<&TypedRoot, Fault> {
        vm.check_dynamic_host(&self.0, self.ty())
            .map_err(handle_fault)?;
        Ok(&self.0)
    }
}

impl Runtime {
    /// Move a payload into this actor under the exact bound declaration.
    pub fn register_dynamic_host<T: Any + Send>(
        &mut self,
        id: &DynamicHostTypeId<T>,
        payload: T,
    ) -> Result<DynamicRegisteredHost, ExecutionError> {
        self.vm.check_host_lineage(id.lineage)?;
        Ok(DynamicRegisteredHost(
            self.vm.insert_host(&id.schema, payload)?,
        ))
    }

    /// Mint an independent proxy for a live registration of this actor.
    pub fn root_dynamic_host(
        &mut self,
        registration: &DynamicRegisteredHost,
    ) -> Result<DynamicHostRoot, ExecutionError> {
        Ok(DynamicHostRoot(
            self.vm
                .registered_host_root(registration.0)
                .map_err(handle_fault)?,
        ))
    }

    /// Revoke all existing aliases before destroying the payload.
    pub fn remove_dynamic_host(
        &mut self,
        registration: &DynamicRegisteredHost,
    ) -> Result<(), ExecutionError> {
        Ok(self.vm.remove_host(registration.0).map_err(handle_fault)?)
    }

    /// Lend the leading parameter for a single synchronous activation. Only
    /// the trailing arguments are supplied in `args`. String results stay rooted.
    pub fn call_dynamic_scoped<T: Any + Send>(
        &mut self,
        function: &Func,
        id: &DynamicHostTypeId<T>,
        receiver: &mut T,
        args: &[Value],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        if function.is_async() {
            return Err(Fault::InvalidHandle.into());
        }
        self.with_execution_cancel(cancel, |vm, cancel| {
            let slot = vm.select_named(&function.entry, cancel)?;
            vm.check_host_lineage(id.lineage)?;
            let Some((first, tail)) = function.params().split_first() else {
                return Err(Fault::InvalidEntry.into());
            };
            if !matches!(first, ValType::Host(ty) if ty == id.ty()) {
                return Err(Fault::ArgumentTypeMismatch {
                    index: 0,
                    expected: first.clone(),
                    actual: ValType::Host(id.ty().clone()),
                }
                .into());
            }
            let limits = vm.conversion_limits;
            let value = invoke_checked(
                vm,
                tail.iter().cloned().map(Ok),
                args,
                |vm, arg, index| arg.prepare(vm, limits, cancel, index),
                |vm, arguments| vm.run_selected_host(&id.schema, receiver, slot, arguments, cancel),
            )?;
            Ok(Value::decode(
                vm,
                function.return_type(),
                function.layout.as_ref(),
                value,
                StringOutput::Rooted,
                cancel,
            )?)
        })
    }
}
