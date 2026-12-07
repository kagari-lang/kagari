//! Explicit trusted native bundle commands; linking stays at the IO boundary.
use crate::CliError;
#[cfg(feature = "aot")]
use crate::{cli_engine, output_bindings, print_embedding_error, print_source_error, read_source};
#[cfg(feature = "aot")]
use kagari::{
    aot::{AotBundle, AotError},
    context::{ExecutionContext, JitPolicy},
    engine::source::PreparationOptions,
    program::aot::AotBuild,
};
#[cfg(feature = "aot")]
use kagari_codegen_cranelift::CraneliftBackend;
#[cfg(feature = "aot")]
use kagari_runtime::{module::entry::ProgramEntry, value_semantics::format_value};
#[cfg(feature = "aot")]
use kagari_stdlib::portable;
use std::path::Path;
#[cfg(feature = "aot")]
use std::{env, process::Command};

#[cfg(feature = "aot")]
pub(super) fn build(source: &Path, output: &Path) -> Result<(), CliError> {
    let engine = cli_engine()?;
    let options = PreparationOptions {
        retain_native_input: true,
        ..Default::default()
    };
    let cancel = options.lowering.cancel.clone();
    let compilation = engine
        .compile(read_source(source)?, options)
        .map_err(|error| print_source_error(&engine, error))?;
    let mut backend =
        CraneliftBackend::for_aot().map_err(|e| CliError::message(1, e.to_string()))?;
    let build = AotBuild::compile(compilation, ProgramEntry::Main, &mut backend, &cancel)
        .map_err(|e| CliError::message(1, e.to_string()))?;
    let linker = env::var_os("KAGARI_AOT_LINKER").unwrap_or_else(|| "lld-link".into());
    build
        .publish(output, &cancel, |object, image, symbol| {
            let result = Command::new(&linker)
                .args([
                    "/DLL",
                    "/NOENTRY",
                    "/NODEFAULTLIB",
                    "/MACHINE:X64",
                    "/NOLOGO",
                ])
                .arg(format!("/OUT:{}", image.display()))
                .arg(format!("/EXPORT:{symbol}"))
                .arg(object)
                .output()
                .map_err(|e| {
                    AotError(format!(
                        "cannot run linker {linker:?}: {e}; set KAGARI_AOT_LINKER"
                    ))
                })?;
            if !result.status.success() {
                return Err(AotError(format!(
                    "linker failed ({}): {}{}",
                    result.status,
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr)
                )));
            }
            Ok(())
        })
        .map_err(|e| CliError::message(1, e.to_string()))?;
    println!("built native bundle {}", output.display());
    Ok(())
}

#[cfg(feature = "aot")]
pub(super) fn run(directory: &Path) -> Result<(), CliError> {
    let context = ExecutionContext {
        jit_policy: JitPolicy::Enabled,
        ..Default::default()
    };
    // SAFETY: `kg run --aot` explicitly opts in to trusted native code. Its documented
    // host contract requires an authenticated, immutable deployment directory.
    let bundle = unsafe {
        AotBundle::load(
            &directory
                .canonicalize()
                .map_err(|e| CliError::message(1, e.to_string()))?,
            &context.cancellation,
        )
    }
    .map_err(|e| CliError::message(1, e.to_string()))?;
    let installation = portable::installation(Some(output_bindings()), &context.cancellation)
        .map_err(print_embedding_error)?;
    let mut runtime = installation.runtime(Default::default());
    runtime.set_default_context(context.clone());
    let loaded = runtime
        .load_program(bundle.program(), Default::default())
        .map_err(print_embedding_error)?;
    let prepared = bundle
        .install(&mut runtime, &loaded)
        .map_err(|e| CliError::message(1, e.to_string()))?;
    let report = runtime
        .execute_prepared(&loaded, bundle.entry(), &[], &context, &prepared)
        .map_err(print_embedding_error)?;
    let value =
        format_value(&mut runtime, &report.return_value, true).map_err(print_embedding_error)?;
    println!("{:?}: {value}", report.jit.as_ref().map(|jit| jit.status));
    if let Some(failure) = report.failure {
        return Err(CliError::message(1, format!("Result::Err: {failure}")));
    }
    Ok(())
}

#[cfg(not(feature = "aot"))]
pub(super) fn build(_: &Path, _: &Path) -> Result<(), CliError> {
    Err(CliError::message(
        2,
        "`kg build --aot` requires the aot Cargo feature",
    ))
}

#[cfg(not(feature = "aot"))]
pub(super) fn run(_: &Path) -> Result<(), CliError> {
    Err(CliError::message(
        2,
        "`kg run --aot` requires the aot Cargo feature",
    ))
}
