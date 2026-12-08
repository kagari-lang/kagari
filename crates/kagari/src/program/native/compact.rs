//! Explicit JIT preparation for the normal entry of a verified Compact artifact.
#[cfg(all(test, feature = "source"))]
mod tests;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    compact::{
        native::{
            scalar::{self, ScalarSink},
            validate,
        },
        verify::VerifiedCompactProgram,
    },
    program::ModuleRef,
};
use kagari_codegen::{
    compact::CompactEntryBackend,
    diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{AotAdmissionError, Engine, Program};

#[derive(Debug, thiserror::Error)]
pub enum CompactJitError {
    #[error("Compact JIT preparation cancelled")]
    Cancelled,

    #[error("no closed named Compact artifact entry")]
    MissingEntry,

    #[error("Compact JIT compilation failed: {0:?}")]
    Compile(BackendCompileError),

    #[error("Compact native entry installation failed: {0}")]
    Link(#[from] AotAdmissionError),
}

/// Compile and link the normal entry of this exact verifier seal using the
/// engine's installed providers. Unsupported bodies return a compilation error;
/// this function never links or executes an interpreted alternative.
pub fn link_entry(
    engine: &Engine,
    program: VerifiedCompactProgram,
    backend: &impl CompactEntryBackend,
    cancel: &CancellationToken,
) -> Result<Program, CompactJitError> {
    let (id, owner) = select_entry(&program, cancel)?;
    let compiled = backend.compile_projected_entry(
        id,
        |mut sink| {
            scalar::project(
                &program,
                id,
                cancel,
                &mut sink,
                &ScalarSink {
                    slot: |sink, ty| sink.slot(ty),
                    poll: |sink, pc| sink.poll(pc),
                    constant: |sink, dst, value| sink.constant(dst, value),
                    copy: |sink, dst, src| sink.copy(dst, src),
                    binary: |sink, pc, op, dst, lhs, rhs| sink.binary_i32(pc, op, dst, lhs, rhs),
                    reject: |error| BackendCompileError::unsupported(error.to_string()),
                },
            )
        },
        |artifact| {
            validate(&program, id, artifact, cancel)
                .map(|_| ())
                .map_err(|error| BackendCompileError {
                    diagnostics: vec![BackendDiagnostic {
                        kind: BackendDiagnosticKind::InvalidInput,
                        message: error.to_string(),
                    }],
                })
        },
    );
    check_cancel(cancel)?;
    let native = compiled.map_err(CompactJitError::Compile)?;
    // SAFETY: the trusted backend compiled the independent projection of this
    // same immutable seal and selected body. The product owns the native code.
    Ok(unsafe { engine.link_native_entry(program, owner, native, cancel) }?)
}

fn select_entry(
    program: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<(FunctionRef, ModuleRef), CompactJitError> {
    check_cancel(cancel)?;
    let artifact = program.program();
    let entry = artifact
        .exports
        .entry
        .as_ref()
        .ok_or(CompactJitError::MissingEntry)?;
    for (index, body) in artifact.functions.iter().enumerate() {
        check_cancel(cancel)?;
        let identity = &body.identity;
        if identity.arguments.is_empty()
            && identity.generated.is_none()
            && identity.named_declaration() == Some(entry)
        {
            let id = FunctionRef::new(index);
            return Ok((id, program.owner_module(id).expect("verified entry owner")));
        }
    }
    Err(CompactJitError::MissingEntry)
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), CompactJitError> {
    cancel.check().map_err(|_| CompactJitError::Cancelled)
}
