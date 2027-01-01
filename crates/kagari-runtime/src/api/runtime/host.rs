use std::{any::Any, sync::Arc};

use crate::{
    api::{
        program::TypedFunc,
        value::{
            Declared, HostMode, HostRoot, Parameter, Parameters, RegisteredHost, Sdk, ValueType,
        },
    },
    host::{HostFault, HostHandle, HostSchema, HostType},
    native::binding::{NativeFault, host::HostDeclaration},
    vm::{ExecutionError, Fault, TypedRoot, Vm, native::host::HostCtx},
};

use super::Runtime;

impl HostCtx<'_, '_, '_> {
    /// Call a bound export in the active image after any payload accessor
    /// has returned. Reservations stay active and nested calls see their
    /// conflicts. Terminal failures also end the surrounding script call.
    pub fn reenter<A: Parameters, R: ValueType>(
        &mut self,
        function: TypedFunc<A, R>,
        inputs: A::Inputs<'_>,
    ) -> Result<R, NativeFault> {
        let inputs = A::encode(inputs);
        let value = self.reenter_entry(&function.entry, inputs.as_ref())?;
        Ok(R::read(value))
    }
}

impl<T: HostType> HostMode<T> for Sdk {
    fn root(vm: &mut Vm, handle: HostHandle) -> Result<TypedRoot, Fault> {
        let schema = vm.sdk_host_schema::<T>()?.clone();
        vm.host_root(handle, schema.ty())
    }
}

impl<D: HostDeclaration> HostMode<D> for Declared {
    fn root(vm: &mut Vm, handle: HostHandle) -> Result<TypedRoot, Fault> {
        vm.host_root(handle, &HostRoot::<D, Declared>::ty())
    }
}

#[allow(
    private_bounds,
    reason = "only the runtime defines Host identity modes"
)]
impl Runtime {
    /// Move an SDK payload into this actor's store until removal or shutdown.
    pub fn register_host<T: HostType>(
        &mut self,
        payload: T,
    ) -> Result<RegisteredHost<T>, ExecutionError> {
        let schema = self.vm.sdk_host_schema::<T>()?.clone();
        Ok(RegisteredHost::new(self.vm.insert_host(&schema, payload)?))
    }

    /// Register payload `P` under the exact installed schema for declaration `D`.
    pub fn register_host_as<D: HostDeclaration, P: Any + Send>(
        &mut self,
        schema: &Arc<HostSchema>,
        payload: P,
    ) -> Result<RegisteredHost<D, Declared>, ExecutionError> {
        if schema.ty() != &HostRoot::<D, Declared>::ty() {
            return Err(Fault::from(HostFault::SchemaMismatch).into());
        }
        Ok(RegisteredHost::new(self.vm.insert_host(schema, payload)?))
    }

    /// Create a rooted script proxy for a live registration of this actor.
    pub fn root_host<T, M: HostMode<T>>(
        &mut self,
        registration: &RegisteredHost<T, M>,
    ) -> Result<HostRoot<T, M>, ExecutionError> {
        Ok(HostRoot::new(M::root(&mut self.vm, registration.handle())?))
    }

    /// Borrow a live SDK payload for the duration of `read`.
    pub fn read_host<T: HostType, R>(
        &mut self,
        registration: &RegisteredHost<T>,
        read: impl FnOnce(&T) -> R,
    ) -> Result<R, ExecutionError> {
        Ok(self
            .vm
            .with_sdk_host::<T, _>(registration.handle(), |receiver| receiver.read(read))?)
    }

    /// Exclusively borrow a live SDK payload for the duration of `edit`.
    pub fn edit_host<T: HostType, R>(
        &mut self,
        registration: &RegisteredHost<T>,
        edit: impl FnOnce(&mut T) -> R,
    ) -> Result<R, ExecutionError> {
        Ok(self
            .vm
            .with_sdk_host::<T, _>(registration.handle(), |receiver| receiver.write(edit))?)
    }

    /// Remove the Rust payload and revoke its existing script proxies. A stale
    /// or foreign registration cannot remove a later occupant of the same slot.
    pub fn remove_host<T, M: HostMode<T>>(
        &mut self,
        registration: &RegisteredHost<T, M>,
    ) -> Result<(), ExecutionError> {
        Ok(self.vm.remove_host(registration.handle())?)
    }
}
