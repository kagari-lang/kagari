//! Native module registration shared by image generation and portable installation.
#[cfg(feature = "collections")]
use crate::collections;
#[cfg(feature = "debug")]
use crate::debug;
#[cfg(feature = "digest")]
use crate::digest;
#[cfg(feature = "io")]
use crate::io;
#[cfg(feature = "json")]
use crate::json;
#[cfg(feature = "log")]
use crate::log;
#[cfg(feature = "math")]
use crate::math;
#[cfg(feature = "random")]
use crate::random;
use crate::{namespaces, portable::InstallationOptions, selection::StdModule};
use kagari_base::identity::ModuleIdentity;
use kagari_runtime::native::bundled::{NativeModule, NativeResult};

/// Register the selected group. Its independently checked image authorizes each adapter.
pub fn registration(
    group: StdModule,
    options: &mut InstallationOptions,
) -> NativeResult<(ModuleIdentity, NativeModule)> {
    let owner = namespaces::module("std", group.name()).expect("bundled Std module path fits");
    let mut module = NativeModule::new();
    register(group, &mut module, options)?;
    Ok((owner, module))
}

fn register(
    group: StdModule,
    _module: &mut NativeModule,
    _options: &mut InstallationOptions,
) -> NativeResult<()> {
    match group {
        #[cfg(feature = "time")]
        StdModule::Time => Ok(()),
        #[cfg(feature = "bytes")]
        StdModule::Bytes => Ok(()),
        #[cfg(feature = "collections")]
        StdModule::Collections => {
            collections::register(_module);
            Ok(())
        }
        #[cfg(feature = "debug")]
        StdModule::Debug => {
            debug::register(_module);
            Ok(())
        }
        #[cfg(feature = "digest")]
        StdModule::Digest => {
            digest::register(_module);
            Ok(())
        }
        #[cfg(feature = "json")]
        StdModule::Json => {
            json::register(_module, _options.json);
            Ok(())
        }
        #[cfg(feature = "math")]
        StdModule::Math => {
            math::register(_module);
            Ok(())
        }
        #[cfg(feature = "random")]
        StdModule::Random => {
            random::register(_module);
            Ok(())
        }
        #[cfg(feature = "log")]
        StdModule::Log => log::register(_module, _options.log.take()),
        #[cfg(feature = "io")]
        StdModule::Io => {
            _module.extend(_options.output.take().unwrap_or_else(io::stdout));
            Ok(())
        }
    }
}
