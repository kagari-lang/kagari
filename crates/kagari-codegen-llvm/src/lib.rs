//! Offline LLVM lowering of independently verified Compact SSA.
mod function;
mod numeric;
pub mod win64;

use function::Function;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind};
use kagari_exec::{jit::JitBody, native_bundle::TARGET};

/// Emit one Windows x64 LLVM module for the selected scalar bodies.
///
/// The input preserves the original program indices. Only absent entries
/// may be omitted. An unsupported operation or cancellation fails the
/// entire module. This returns diagnostic IR without deployment evidence.
pub fn emit_ir(
    bodies: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<String, BackendCompileError> {
    check(cancel)?;
    if usize::BITS != 64 {
        return Err(BackendCompileError::unsupported(
            "Windows x64 context layout required",
        ));
    }
    let mut ir = format!(
        r#"target datalayout = "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
target triple = "{TARGET}"
"#
    );
    let mut floats = false;
    for (index, body) in bodies.iter().enumerate() {
        check(cancel)?;
        if let Some(body) = body {
            let index = u32::try_from(index).map_err(|_| invalid("function index exceeds u32"))?;
            floats |= Function::emit(&mut ir, index, body, cancel)?;
        }
    }
    // MSVC's CRT marker requests x87 setup and formatted I/O support.
    // The standalone x64 SSE2 image has neither dependency.
    if floats {
        ir.push_str("\n@_fltused = constant i32 0\n");
    }
    Ok(ir)
}

fn invalid(message: &str) -> BackendCompileError {
    BackendCompileError {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InvalidInput,
            message: message.into(),
        }],
    }
}

fn check(cancel: &CancellationToken) -> Result<(), BackendCompileError> {
    cancel.check().map_err(|_| BackendCompileError {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InternalError,
            message: "Compact native compilation cancelled".into(),
        }],
    })
}
