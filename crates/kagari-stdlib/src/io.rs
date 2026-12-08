//! Optional text output backed by an explicitly supplied host sink.
use kagari_exec::declarations::host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle};
use kagari_runtime::{
    host::HostError,
    native::{
        assembly::authoring::PendingBinding,
        bundled::{Binding, CompactBinding},
        host,
    },
    value::view::ValueView,
};
use std::sync::Arc;

/// Named callbacks and Host policies for the two optional `std::io` declarations.
pub type OutputBindings = [Binding; 2];

/// Connect `print` and `println` to one host text sink.
///
/// Each invocation lends the message as `&str` once, with `""` for `print`
/// or `"\n"` for `println`. Write the message followed by the suffix;
/// sink errors trap through the normal Host call boundary.
pub fn bindings(
    write: impl Fn(&str, &'static str) -> Result<(), HostError> + Send + Sync + 'static,
) -> OutputBindings {
    let write = Arc::new(write);
    entries(|suffix, policy| {
        let legacy = write.clone();
        let compact = write.clone();
        (
            PendingBinding::implementation_send(host::callback(policy, move |cx, arguments| {
                let [message] = arguments else {
                    return Err(HostError::new("std::io output expects one String"));
                };
                cx.read_string(message, |text| legacy(text, suffix))
                    .map_err(|error| HostError::new(error.to_string()))??;
                Ok(ValueView::unit())
            })),
            Some(CompactBinding::host_text(move |text| compact(text, suffix))),
        )
    })
}

fn entries(
    mut adapter: impl FnMut(&'static str, HostCallPolicy) -> (PendingBinding, Option<CompactBinding>),
) -> OutputBindings {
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
        let (pending, compact) = adapter(suffix, policy.clone());
        let mut binding = Binding::function(name, pending);
        binding.host_policy = Some(policy);
        binding.compact = compact;
        binding
    })
}

// Existing legacy execution tests use an effect site to trigger GC or reentry.
// Those capabilities are not part of the installed text sink contract.
#[cfg(test)]
pub(crate) fn legacy_test_bindings(
    write: impl for<'call> Fn(
        &mut kagari_runtime::host::HostCallContext<'call>,
        &ValueView<'call>,
        &'static str,
    ) -> Result<(), HostError>
    + Send
    + Sync
    + 'static,
) -> OutputBindings {
    let write = Arc::new(write);
    entries(|suffix, policy| {
        let write = write.clone();
        (
            PendingBinding::implementation_send(host::callback(policy, move |cx, arguments| {
                write(cx, &arguments[0], suffix)?;
                Ok(ValueView::unit())
            })),
            None,
        )
    })
}
