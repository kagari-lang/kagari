//! Host-facing observation using the VM's existing step and Watch contracts.

use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::kernel::{
    api::value::{Parameter, StringRoot, ValueType, sealed::ValueType as _},
    scalar::Scalar,
    vm::{
        ExecutionError, Location, Value,
        debug::{DebugPoint, DebugTarget, WatchValue},
        driver::DriveStatus,
    },
};

use super::{Runtime, Task, entry::EntryTask, reflection::IndexedRoot};

impl Runtime {
    /// Observe host-owned roots during this bounded drive. The observer sees
    /// pre-instruction points; observing or matching a step does not pause the drive.
    pub fn drive_observed(
        &mut self,
        budget: usize,
        observer: &mut dyn FnMut(&mut DebugPoint<'_, '_>),
    ) -> Result<DriveStatus, ExecutionError> {
        self.vm
            .drive_observed(budget, observer, self.watchdog.take().as_ref())
            .map_err(Into::into)
    }

    /// Read a saved local without running code. Missing, inactive and foreign
    /// targets are unavailable, as are locals that could not be retained.
    pub fn watch_parked(
        &mut self,
        target: DebugTarget<'_>,
        depth: usize,
        name: &str,
    ) -> Result<WatchValue, ExecutionError> {
        self.vm
            .watch_parked(target.handle(), depth, name)
            .map_err(Into::into)
    }

    /// Locate a parked frame in the exact body it will resume, not current dispatch.
    pub fn parked_location(&self, target: DebugTarget<'_>, depth: usize) -> Option<Location> {
        self.vm.parked_location(target.handle(), depth)
    }
}

impl<R: ValueType> Task<R> {
    /// Borrow the task's debugger identity, without transferring task ownership.
    pub fn debug_target(&self) -> DebugTarget<'_> {
        DebugTarget::new(&self.handle)
    }
}

impl EntryTask {
    /// Borrow the entry's debugger identity, without transferring task ownership.
    pub fn debug_target(&self) -> DebugTarget<'_> {
        DebugTarget::new(self.debug_handle())
    }
}

impl WatchValue {
    /// The exact executable value type, or `None` when this local is unavailable.
    pub fn ty(&self) -> Option<&Ty> {
        Some(self.observed()?.0)
    }

    /// Decode an exactly typed scalar. No bank bits or coercions are exposed.
    pub fn scalar<T: Scalar>(&self) -> Option<T> {
        let (ty, value) = self.observed()?;
        if ty != &T::ty() {
            return None;
        }
        match *value {
            Value::Unit if T::TYPE == BuiltinType::Unit => T::decode(0),
            Value::Scalar(bits) if T::TYPE != BuiltinType::Unit => T::decode(bits),
            _ => None,
        }
    }

    /// Keep a watched string independently; only the owning actor can read it.
    pub fn string_root(&self) -> Option<StringRoot> {
        let (ty, value) = self.observed()?;
        (ty == &StringRoot::ty()).then(|| StringRoot::read(value))
    }

    /// Reuse the actor's checked indexed reflection for a watched array or tuple.
    pub fn indexed_root(&self) -> Option<IndexedRoot> {
        IndexedRoot::from_root(self.root()?)
    }
}
