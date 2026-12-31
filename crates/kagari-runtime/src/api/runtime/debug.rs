//! Host-facing observation using the VM's existing step and Watch contracts.

#[cfg(feature = "debugger")]
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[cfg(feature = "debugger")]
use crate::debugger::{
    Breakpoint, DebugBodyLifetime, DebugEndpoint, DebugSites, DebugSources, InspectPolicy,
    SiteSource,
};
use crate::{
    api::value::{Parameter, StringRoot, sealed::ValueType as _},
    scalar::Scalar,
    vm::{
        ExecutionError, Location, Value,
        debug::{DebugPoint, DebugTarget, WatchValue},
        driver::DriveStatus,
    },
};

use super::{Runtime, Task, entry::EntryTask, reflection::IndexedRoot};

impl Runtime {
    /// Enable listening at construction or between top-level calls with no active
    /// execution frames, closing any previous endpoint. Exclusive access to the
    /// actor prevents changing dispatch underneath a live stack.
    ///
    /// Listening disables JIT, AOT entry and the ARM64 fast segment for this
    /// actor even before attach. Service the endpoint on another thread: a stop
    /// blocks the original caller without releasing Host loans.
    #[cfg(feature = "debugger")]
    pub fn listen_debugger(&mut self) -> DebugEndpoint {
        self.listen_debugger_with(InspectPolicy::default())
    }

    /// Select inspection rights for the lifetime of the new endpoint.
    #[cfg(feature = "debugger")]
    pub fn listen_debugger_with(&mut self, policy: InspectPolicy) -> DebugEndpoint {
        self.vm.listen_debugger(policy)
    }

    /// Listen with an actor-local source index initialized from `debug_sites`.
    /// Subsequent adoption and retained-body selection update that same index.
    /// As with `listen_debugger`, enable only while idle. Listening disables
    /// JIT, AOT and ARM64 fast segments even before a client attaches.
    #[cfg(feature = "debugger")]
    pub fn listen_debugger_with_sources(
        &mut self,
        policy: InspectPolicy,
        sources: impl DebugSources,
    ) -> DebugEndpoint {
        self.vm.listen_debugger_with_sources(policy, sources)
    }

    /// Visit executable word starts in this actor's adopted revision, without
    /// adopting updates or enabling control. Resolves deferred origins but does
    /// not recover watches. Discard partial results on cancellation.
    #[cfg(feature = "debugger")]
    pub fn debug_sites(
        &self,
        cancel: &CancellationToken,
        visit: impl FnMut(Breakpoint, Option<SiteSource<'_>>, &DebugBodyLifetime),
    ) -> Result<(), Cancelled> {
        DebugSites::adopted(self.vm.debug_image()).visit(cancel, visit)
    }

    /// Observe host-owned roots while driving ready work to completion or waiting.
    /// The observer sees pre-instruction points; matching a step does not pause the drive.
    pub fn drive_observed(
        &mut self,
        observer: &mut dyn FnMut(&mut DebugPoint<'_, '_>),
    ) -> Result<DriveStatus, ExecutionError> {
        self.vm
            .drive_observed(observer, self.watchdog.take().as_ref())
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

impl<R> Task<R> {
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
        (ty == &StringRoot::ty()).then(|| StringRoot::read(value.clone()))
    }

    /// Reuse the actor's checked indexed reflection for a watched array or tuple.
    pub fn indexed_root(&self) -> Option<IndexedRoot> {
        IndexedRoot::from_root(self.root()?)
    }
}
