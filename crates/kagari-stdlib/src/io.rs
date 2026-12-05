//! Optional text output backed by an explicitly supplied host sink.
use kagari_contract::declarations::host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle};
use kagari_runtime::{
    host::{HostCallContext, HostError},
    native::{assembly::authoring::PendingBinding, host},
    value::view::ValueView,
};
use std::sync::Arc;

/// Ordinary Kagari declarations for the optional `std::io` module.
/// Named callbacks and Host policies for the two optional `std::io` declarations.
pub type OutputBindings = [(&'static str, HostCallPolicy, PendingBinding); 2];

/// Return the named `print` and `println` callbacks and their Host policies for the authored I/O module.
///
/// Each invocation calls `write` once with the protected String and `""` for
/// `print` or `"\n"` for `println`. Write the message followed by the suffix;
/// sink errors trap through the normal host-call boundary.
pub fn bindings(
    write: impl for<'call> Fn(
        &mut HostCallContext<'call>,
        &ValueView<'call>,
        &'static str,
    ) -> Result<(), HostError>
    + Send
    + Sync
    + 'static,
) -> OutputBindings {
    let write = Arc::new(write);
    [("print", ""), ("println", "\n")].map(|(name, suffix)| {
        let policy = HostCallPolicy {
            passing: vec![HostPassingStyle::SharedBorrow],
            effects: HostFunctionEffects {
                may_trap: true,
                may_call_host_services: true,
                may_mutate_host_state: true,
                ..Default::default()
            },
        };
        let write = write.clone();
        let binding = host::callback(policy.clone(), move |context, arguments| {
            let [message] = arguments else {
                return Err(HostError::new("std::io output expects one String"));
            };
            write(context, message, suffix)?;
            Ok(ValueView::unit())
        });
        (name, policy, PendingBinding::implementation_send(binding))
    })
}
