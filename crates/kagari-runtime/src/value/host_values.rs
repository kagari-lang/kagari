//! Immutable Host root capabilities contain no Rust state addresses.
use crate::{
    host::HostRootHandle,
    value::{carriers::ManagedRepresentation, kind::ObjectKind},
};
use kagari_gc::{
    access::Scope,
    error::GcError,
    object::{Gc, GcObject},
    scan::{EdgeVisitor, ScanBudget, ScanKind, ScanStatus},
};

/// The owning Host registry authenticates this capability before use.
/// Retaining its GC wrapper cannot extend the lifetime of the Host root.
#[derive(Debug)]
pub(crate) struct HostRootObject {
    handle: HostRootHandle,
}

impl HostRootObject {
    pub(crate) fn alloc<'gc>(
        cx: &mut Scope<'gc>,
        handle: HostRootHandle,
    ) -> Result<Gc<'gc, Self>, GcError> {
        cx.alloc_leaf(Self { handle })
    }

    pub(crate) fn handle(&self) -> HostRootHandle {
        self.handle
    }
}

impl ManagedRepresentation for HostRootObject {
    const KIND: ObjectKind = ObjectKind::HostRoot;
}

// SAFETY: immutable capability IDs have no managed edges, Rust pointers,
// indirect backing or peer-aware destructors. Actual Host access stays
// at the checked registry/loan boundary, outside the script heap.
unsafe impl GcObject for HostRootObject {
    type ScanState = ();

    const SCAN_KIND: ScanKind = ScanKind::EdgeFree;

    fn begin_scan(&self) {}

    fn scan(
        &self,
        _: &mut (),
        _: &mut ScanBudget,
        _: &mut EdgeVisitor<'_>,
    ) -> Result<ScanStatus, GcError> {
        Ok(ScanStatus::Complete)
    }
}
