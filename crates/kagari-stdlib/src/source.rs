//! Native module registration shared by image generation and portable installation.
#[cfg(feature = "collections")]
use crate::collections;
#[cfg(feature = "debug")]
use crate::debug;
#[cfg(feature = "io")]
use crate::io;
#[cfg(feature = "json")]
use crate::json;
#[cfg(feature = "math")]
use crate::math;
#[cfg(feature = "random")]
use crate::random;
use crate::{namespaces, portable::InstallationOptions, selection::StdModule};
use kagari_base::identity::ModuleIdentity;
use kagari_runtime::native::bundled::NativeModule;

/// Register the selected group. Its independently checked image authorizes each adapter.
pub fn registration(
    group: StdModule,
    options: &mut InstallationOptions,
) -> (ModuleIdentity, NativeModule) {
    let owner = namespaces::module("std", group.name()).expect("bundled Std module path fits");
    let mut module = NativeModule::new();
    register(group, &mut module, options);
    (owner, module)
}

fn register(group: StdModule, _module: &mut NativeModule, _options: &mut InstallationOptions) {
    match group {
        #[cfg(feature = "collections")]
        StdModule::Collections => collections::register(_module),
        #[cfg(feature = "debug")]
        StdModule::Debug => debug::register(_module),
        #[cfg(feature = "json")]
        StdModule::Json => json::register(_module, _options.json),
        #[cfg(feature = "math")]
        StdModule::Math => math::register(_module),
        #[cfg(feature = "random")]
        StdModule::Random => random::register(_module),
        #[cfg(feature = "io")]
        StdModule::Io => _module.extend(_options.output.take().unwrap_or_else(io::stdout)),
    }
}
