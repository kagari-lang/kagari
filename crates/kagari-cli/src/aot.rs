//! Explicit trusted native bundle commands; linking stays at the IO boundary.
use crate::{CliError, compact::Images};
#[cfg(feature = "aot")]
use crate::{
    cli_engine,
    compact::{check_file, entry, export_artifact},
    output_bindings, print_embedding_error, print_source_error, read_source,
};
#[cfg(feature = "aot")]
use kagari::{
    aot::{AotBundle, AotError, compact::CompactAotBundle},
    context::{ExecutionContext, JitPolicy},
    engine::source::PreparationOptions,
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
#[cfg(feature = "aot")]
use kagari_runtime::{module::entry::ProgramEntry, value_semantics::format_value};
#[cfg(feature = "aot")]
use kagari_stdlib::portable;
use std::path::Path;
#[cfg(feature = "aot")]
use std::{env, process::Command};

#[cfg(feature = "aot")]
pub(super) fn build(
    images: Option<Images<'_>>,
    source: &Path,
    output: &Path,
) -> Result<(), CliError> {
    if let Some(images) = images {
        return build_compact(images, source, output);
    }
    let engine = cli_engine()?;
    let options = PreparationOptions {
        retain_native_input: true,
        ..Default::default()
    };
    let cancel = options.lowering.cancel.clone();
    let compilation = engine
        .compile(read_source(source)?, options)
        .map_err(|error| print_source_error(engine.source_session(), error))?;
    let mut backend =
        CraneliftBackend::for_aot().map_err(|e| CliError::message(1, e.to_string()))?;
    let build = AotBuild::compile(compilation, ProgramEntry::Main, &mut backend, &cancel)
        .map_err(|e| CliError::message(1, e.to_string()))?;
    publish(build, output, &cancel)
}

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
pub(super) fn run(images: Option<Images<'_>>, directory: &Path) -> Result<(), CliError> {
    if let Some(images) = images {
        return run_compact(images, directory);
    }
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

#[cfg(feature = "aot")]
fn build_compact(images: Images<'_>, source: &Path, output: &Path) -> Result<(), CliError> {
    let backend =
        CraneliftBackend::for_aot().map_err(|error| CliError::message(1, error.to_string()))?;
    let cancel = CancellationToken::default();
    let (engine, _) = images.source_session(&cancel)?;
    let checked = check_file(&engine, source, &cancel)?;
    let artifact = export_artifact(&engine, &checked, &cancel)?;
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
    let build = AotBuild::from_compact_object(artifact, backend.configuration(), product, &cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    publish(build, output, &cancel)
}

#[cfg(feature = "aot")]
fn run_compact(images: Images<'_>, directory: &Path) -> Result<(), CliError> {
    let cancel = CancellationToken::default();
    let directory = directory
        .canonicalize()
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let engine = images.runtime_engine(&cancel)?;
    // SAFETY: `kg run --aot` requires a trusted producer and an authenticated,
    // immutable deployment directory (including its native dependencies).
    let bundle = unsafe { CompactAotBundle::load(&directory, &cancel) }
        .map_err(|error| CliError::message(1, error.to_string()))?;
    let program = bundle
        .link(&engine, &cancel)
        .map_err(|error| CliError::message(1, error.to_string()))?;
    entry::run(&program, true, &cancel)
}

#[cfg(not(feature = "aot"))]
pub(super) fn build(_: Option<Images<'_>>, _: &Path, _: &Path) -> Result<(), CliError> {
    Err(CliError::message(
        2,
        "`kg build --aot` requires the aot Cargo feature",
    ))
}

#[cfg(not(feature = "aot"))]
pub(super) fn run(_: Option<Images<'_>>, _: &Path) -> Result<(), CliError> {
    Err(CliError::message(
        2,
        "`kg run --aot` requires the aot Cargo feature",
    ))
}
