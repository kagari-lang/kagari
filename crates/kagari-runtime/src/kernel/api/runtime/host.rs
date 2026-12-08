use std::{any::Any, sync::Arc};

use crate::kernel::{
    api::{
        program::TypedFunc,
        value::{HostRoot, Parameter, Parameters, RegisteredHost, ValueType},
    },
    host::{HostFault, HostSchema},
    native::binding::{NativeFault, host::HostDeclaration},
    vm::{ExecutionError, Fault, native::host::HostCtx},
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
        Ok(R::read(&value))
    }
}

impl Runtime {
    /// Register a Rust-owned payload under the exact schema from this actor's
    /// engine. The payload remains in the actor's Host store.
    pub fn register_host<T: HostDeclaration, P: Any + Send>(
        &mut self,
        schema: &Arc<HostSchema>,
        payload: P,
    ) -> Result<RegisteredHost<T>, ExecutionError> {
        if schema.ty() != &HostRoot::<T>::ty() {
            return Err(Fault::from(HostFault::SchemaMismatch).into());
        }
        Ok(RegisteredHost::new(self.vm.insert_host(schema, payload)?))
    }

    /// Create a rooted script proxy for a live registration of this actor.
    pub fn root_host<T: HostDeclaration>(
        &mut self,
        registration: &RegisteredHost<T>,
    ) -> Result<HostRoot<T>, ExecutionError> {
        let root = self
            .vm
            .host_root(registration.handle(), &HostRoot::<T>::ty())?;
        Ok(HostRoot::new(root))
    }

    /// Remove the Rust payload and revoke its existing script proxies. A stale
    /// or foreign registration cannot remove a later occupant of the same slot.
    pub fn remove_host<T: HostDeclaration>(
        &mut self,
        registration: &RegisteredHost<T>,
    ) -> Result<(), ExecutionError> {
        Ok(self.vm.remove_host(registration.handle())?)
    }
}
