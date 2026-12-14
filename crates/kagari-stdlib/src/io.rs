//! Optional text output backed by an explicitly supplied host sink.
#[cfg(feature = "io")]
use kagari_exec::declarations::host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle};
use kagari_runtime::native::bundled::Binding;
#[cfg(feature = "io")]
use kagari_runtime::{host::HostError, native::bundled::CompactBinding};
#[cfg(feature = "io")]
use std::io::{self, Write};
#[cfg(feature = "io")]
use std::sync::Arc;

#[cfg(feature = "io")]
pub(crate) fn stdout() -> OutputBindings {
    bindings(|text, suffix| {
        let mut out = io::stdout().lock();
        out.write_all(text.as_bytes())
            .and_then(|()| out.write_all(suffix.as_bytes()))
            .map_err(|error| HostError::new(error.to_string()))
    })
}

/// Named callbacks and Host policies for the two optional `std::io` declarations.
pub type OutputBindings = [Binding; 2];

/// Connect `print` and `println` to one host text sink.
///
/// Each invocation lends the message as `&str` once, with `""` for `print`
/// or `"\n"` for `println`. Write the message followed by the suffix;
/// sink errors trap through the normal Host call boundary.
#[cfg(feature = "io")]
pub fn bindings(
    write: impl Fn(&str, &'static str) -> Result<(), HostError> + Send + Sync + 'static,
) -> OutputBindings {
    let write = Arc::new(write);
    [("print", ""), ("println", "\n")].map(|(name, suffix)| {
        let write = Arc::clone(&write);
        let mut binding = Binding::function(
            name,
            CompactBinding::host_text(move |text| write(text, suffix)),
        );
        binding.host_policy = Some(HostCallPolicy {
            passing: vec![HostPassingStyle::SharedBorrow],
            effects: HostFunctionEffects {
                may_trap: true,
                may_call_host_services: true,
                may_mutate_host_state: true,
                ..Default::default()
            },
        });
        binding
    })
}
