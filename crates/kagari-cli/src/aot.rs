//! Explicit trusted native bundle commands; linking stays at the IO boundary.
use crate::CliError;
#[cfg(feature = "aot")]
use crate::compact::{check_file, entry, export_artifact, runtime_engine, source_session};
#[cfg(feature = "aot")]
use kagari::{
    aot::{AotBundle, AotError},
    program::aot::AotBuild,
};
#[cfg(feature = "aot")]
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "aot")]
use kagari_bytecode::compact::native::scalar::{self, ScalarSink};
#[cfg(feature = "aot")]
use kagari_codegen::{diagnostic::BackendCompileError, object::ObjectBackend};
#[cfg(feature = "aot")]
use kagari_codegen_cranelift::CraneliftBackend;
#[cfg(feature = "aot")]
use kagari_exec::ids::FunctionRef;
use std::path::Path;
#[cfg(feature = "aot")]
use std::{env, process::Command};

#[cfg(feature = "aot")]
fn publish(build: AotBuild, output: &Path, cancel: &CancellationToken) -> Result<(), CliError> {
    let linker = env::var_os("KAGARI_AOT_LINKER").unwrap_or_else(|| "lld-link".into());
    build
        .publish(output, cancel, |object, image, symbol| {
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
pub(super) fn build(source: &Path, output: &Path) -> Result<(), CliError> {
    let backend =
        CraneliftBackend::for_aot().map_err(|error| CliError::message(1, error.to_string()))?;
    let cancel = CancellationToken::default();
    let session = source_session(&cancel)?;
    let checked = check_file(&session, source, &cancel)?;
    let artifact = export_artifact(&session, &checked, &cancel)?;
    let program = artifact.program();
    let executable = program.program();
    let missing_entry = || CliError::message(1, "no closed named Compact artifact entry");
    let entry = executable
        .exports
        .entry
        .as_ref()
        .ok_or_else(missing_entry)?;
    let index = executable
        .functions
        .iter()
        .position(|body| {
            body.identity.arguments.is_empty()
                && body.identity.generated.is_none()
                && body.identity.named_declaration() == Some(entry)
        })
        .ok_or_else(missing_entry)?;
    let function = FunctionRef::new(index);
    let product = backend
        .emit_compact_object(function, |sink| {
            scalar::project(
                program,
                function,
                &cancel,
                sink,
                &ScalarSink {
                    slot: |sink, ty| sink.slot(ty),
                    poll: |sink, pc| sink.poll(pc),
                    constant: |sink, dst, value| sink.constant(dst, value),
                    copy: |sink, dst, src| sink.copy(dst, src),
                    binary: |sink, pc, op, dst, lhs, rhs| sink.binary_i32(pc, op, dst, lhs, rhs),
                    reject: |error| BackendCompileError::unsupported(error.to_string()),
                },
            )
        })
        .map_err(|error| CliError::message(1, format!("native preparation failed: {error:?}")))?;
    let build = AotBuild::from_object(artifact, backend.configuration(), product, &cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    publish(build, output, &cancel)
}

#[cfg(feature = "aot")]
pub(super) fn run(directory: &Path) -> Result<(), CliError> {
    let cancel = CancellationToken::default();
    let directory = directory
        .canonicalize()
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let engine = runtime_engine(&cancel)?;
    // SAFETY: `kg run --aot` requires a trusted producer and an authenticated,
    // immutable deployment directory (including its native dependencies).
    let bundle = unsafe { AotBundle::load(&directory, &cancel) }
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let program = bundle
        .link(&engine, &cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    entry::run(&program, true, &cancel)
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
