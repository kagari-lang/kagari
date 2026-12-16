//! Offline LLVM lowering of independently verified Compact SSA.
mod function;
mod numeric;
mod plan;
pub mod win64;

use function::Function;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::check_cancel,
    diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind},
};
use kagari_exec::{jit::JitBody, native_bundle::TARGET};
use plan::Plan;

/// Coverage policy for projected operations outside LLVM lowering.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Unsupported {
    Reject,
    Interpret,
}

/// A complete LLVM module and its exact emission set in original slot order.
#[derive(Debug)]
pub struct Module {
    pub ir: String,
    pub selected: Vec<bool>,
}

/// Lower one Windows x64 module. Decide eligibility while consuming each
/// operation, before invoking external tools. Only unsupported operations
/// can leave a projected body out. Invalid input and cancellation are fatal.
pub fn emit_ir(
    bodies: &[Option<JitBody>],
    unsupported: Unsupported,
    cancel: &CancellationToken,
) -> Result<Module, BackendCompileError> {
    check_cancel(cancel)?;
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
    let mut selected = vec![false; bodies.len()];
    let mut floats = false;
    let mut plan = Plan::new(bodies, cancel)?;
    while let Some((index, convention)) = plan.next() {
        check_cancel(cancel)?;
        if let Some(body) = &bodies[index] {
            let wire = u32::try_from(index).map_err(|_| invalid("function index exceeds u32"))?;
            let start = ir.len();
            match Function::emit(&mut ir, wire, body, convention, cancel) {
                Ok(uses_fp) => {
                    floats |= uses_fp;
                    selected[index] = true;
                    plan.emitted(index, cancel)?;
                }
                Err(error) if unsupported == Unsupported::Interpret && error.is_unsupported() => {
                    ir.truncate(start);
                }
                Err(error) => return Err(error),
            }
        }
    }
    if unsupported == Unsupported::Reject && plan.unresolved() {
        return Err(BackendCompileError::unsupported(
            "unresolved scalar call graph",
        ));
    }
    // MSVC's CRT marker requests x87 setup and formatted I/O support.
    // The standalone x64 SSE2 image has neither dependency.
    if floats {
        ir.push_str("\n@_fltused = constant i32 0\n");
    }
    check_cancel(cancel)?;
    Ok(Module { ir, selected })
}

fn core_symbol(index: usize) -> String {
    format!("kagari_core_{index}")
}

fn invalid(message: &str) -> BackendCompileError {
    BackendCompileError {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InvalidInput,
            message: message.into(),
        }],
    }
}
