//! Shared Host arguments carry only readonly authority.
use crate::{
    error::RuntimeError,
    host::HostRegistry,
    native::binding::NativeResult,
    resource::ResourceState,
    value::{carriers::ScopedValue, host_values::HostRootObject, kind::ObjectKind},
};
use kagari_gc::{access::Scope, error::GcError};

impl HostRegistry {
    /// Create a readonly alias of a live Host capability if it needs narrowing.
    pub(crate) fn narrow_argument_scoped<'gc>(
        &self,
        cx: &mut Scope<'gc>,
        value: ScopedValue<'gc>,
        _resources: &ResourceState,
    ) -> Result<NativeResult<Option<ScopedValue<'gc>>>, GcError> {
        if value.kind() != Some(ObjectKind::HostRoot) {
            return Ok(Err(RuntimeError::host_call_failure(
                "shared Host argument must be a Host root",
            )));
        }
        let object =
            cx.downcast::<HostRootObject>(value.object().ok_or(GcError::Representation)?)?;
        let root = cx.read(object, HostRootObject::handle);
        // Normal argument validation reports stale roots with the callback trace.
        if root.is_readonly() || !self.matches_root(root) {
            return Ok(Ok(None));
        }
        HostRootObject::alloc(cx, root.readonly()).map(|root| Ok(Some(ScopedValue::managed(root))))
    }
}
