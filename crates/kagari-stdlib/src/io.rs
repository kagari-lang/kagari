//! Optional text output backed by an explicitly supplied host sink.
use kagari_runtime::{
    host::{HostCallContext, HostError},
    native::{
        assembly::authoring::PendingBinding,
        binding::{NativeBinding, NativeResult},
        builder::ModuleBuilder,
        catalog::DeclarationCatalog,
        declarations::FunctionDecl,
        host,
        module::NativeModule,
        types::Type,
    },
    value::view::ValueView,
};
use kagari_types::{
    declaration::host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle},
    scalar::BuiltinType,
};
use std::sync::Arc;

/// Ordinary Kagari declarations for the optional `std::io` module.
pub const SOURCE: &str = include_str!("io.kgr");

/// Named callbacks and Host policies for the two optional `std::io` declarations.
pub type OutputBindings = [(&'static str, HostCallPolicy, PendingBinding); 2];

/// Return the named `print` and `println` callbacks and their Host policies for [`SOURCE`].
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
    outputs(Arc::new(write)).map(|output| {
        (
            output.name,
            output.policy,
            PendingBinding::implementation_send(output.binding),
        )
    })
}

/// Build `std::io` independently of the standard bundle. The engine does not
/// expose its functions until this module is installed.
///
/// Each call invokes `write` once with a protected String and its suffix (`""`
/// for `print`, `"\n"` for `println`). Write the message followed by the suffix;
/// callback errors trap through the normal host-call boundary. The sink can use
/// `HostCallContext::read_string` without copying the complete message.
///
/// Returns an error if the module's declarations or bindings cannot be sealed
/// against `catalog`.
pub fn module(
    catalog: &DeclarationCatalog,
    write: impl for<'call> Fn(
        &mut HostCallContext<'call>,
        &ValueView<'call>,
        &'static str,
    ) -> Result<(), HostError>
    + Send
    + Sync
    + 'static,
) -> NativeResult<NativeModule> {
    let mut module = ModuleBuilder::new("std::io", catalog)?;
    for output in outputs(Arc::new(write)) {
        let function = module.define_function(
            FunctionDecl::new(output.name)
                .parameter("message", Type::scalar(BuiltinType::String))
                .documentation(output.documentation)
                .host_policy(output.policy),
        )?;
        module.bind(function, output.binding)?;
    }
    module.finish()
}

type OutputSink = dyn for<'call> Fn(
        &mut HostCallContext<'call>,
        &ValueView<'call>,
        &'static str,
    ) -> Result<(), HostError>
    + Send
    + Sync;

struct Output {
    name: &'static str,
    documentation: &'static str,
    policy: HostCallPolicy,
    binding: NativeBinding,
}

fn outputs(write: Arc<OutputSink>) -> [Output; 2] {
    [
        (
            "print",
            "",
            "Write text to the installed output sink without a newline.",
        ),
        (
            "println",
            "\n",
            "Write text followed by a newline to the installed output sink.",
        ),
    ]
    .map(|(name, suffix, documentation)| {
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
        Output {
            name,
            documentation,
            policy,
            binding,
        }
    })
}
