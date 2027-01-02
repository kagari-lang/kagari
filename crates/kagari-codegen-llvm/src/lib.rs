//! Offline LLVM lowering of independently verified Compact SSA.
mod function;
pub mod win64;

use function::{Entry, Function};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        check_cancel,
        graph::{Binding, Graph, OptConfig},
        physical::call::Schedule,
    },
    diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind},
};
use kagari_exec::{
    jit::JitBody,
    native_bundle::{RELOADABLE_TABLE, TARGET, UpdateMode, static_symbol},
};
use std::fmt::Write;

/// Coverage policy for projected operations outside LLVM lowering.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Unsupported {
    Reject,
    Interpret,
}

/// A complete LLVM module and its exact emission set in original slot order.
#[derive(Debug)]
pub struct Module {
    pub updates: UpdateMode,
    pub ir: String,
    pub selected: Vec<bool>,
    pub requires_core: Vec<bool>,
}

/// Lower one Windows x64 module. Decide eligibility while consuming each
/// operation, before invoking external tools. Only unsupported operations
/// can leave a projected body out. Invalid input and cancellation are fatal.
pub fn emit_ir(
    bodies: &[Option<JitBody>],
    unsupported: Unsupported,
    cancel: &CancellationToken,
) -> Result<Module, BackendCompileError> {
    emit(bodies, None, unsupported, cancel)
}

/// Only sealed ordinary bodies can expose private cores to general callers.
pub fn emit_reloadable(
    bodies: &[Option<JitBody>],
    sealed: &[bool],
    unsupported: Unsupported,
    cancel: &CancellationToken,
) -> Result<Module, BackendCompileError> {
    if bodies.len() != sealed.len() {
        return Err(invalid("incomplete binding scope"));
    }
    emit(bodies, Some(sealed), unsupported, cancel)
}

fn emit(
    bodies: &[Option<JitBody>],
    sealed: Option<&[bool]>,
    unsupported: Unsupported,
    cancel: &CancellationToken,
) -> Result<Module, BackendCompileError> {
    check_cancel(cancel)?;
    if usize::BITS != 64 {
        return Err(BackendCompileError::unsupported(
            "Windows x64 context layout required",
        ));
    }
    let graph = Graph::optimized(bodies, OptConfig::default(), Binding::Rebindable, cancel)?;
    if unsupported == Unsupported::Reject {
        graph.require_all()?;
    }
    let bodies = graph.bodies();
    let mut ir = format!(
        r#"target datalayout = "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
target triple = "{TARGET}"

!0 = !{{!"Kagari storage"}}
!1 = !{{!"managed header and cards", !0}}
!2 = !{{!"field", !0}}
!3 = !{{!"reference element", !0}}
!4 = !{{!"scalar element", !0}}
!5 = !{{!"bank base", !0}}
!6 = !{{!"frame word", !0}}
!11 = !{{!1, !1, i64 0}}
!12 = !{{!2, !2, i64 0}}
!13 = !{{!3, !3, i64 0}}
!14 = !{{!4, !4, i64 0}}
!15 = !{{!5, !5, i64 0}}
!16 = !{{!6, !6, i64 0}}
!17 = !{{!"branch_weights", i32 1, i32 10000}}
"#
    );
    let mut selected = vec![false; bodies.len()];
    let mut requires_core = vec![false; bodies.len()];
    let mut floats = false;
    let plan = Schedule::derive(&graph, cancel)?;
    let mut cores = vec![None; bodies.len()];
    // The current-only graph is reachable solely through a capacity guard.
    // A general caller may never name one of these specialized cores.
    let mut current = sealed.map(|_| vec![None; bodies.len()]);
    for index in plan.order {
        check_cancel(cancel)?;
        if let Some(body) = &bodies[index] {
            let prepared = &plan.functions[index];
            let selection = prepared.offline(body, &cores);
            let fast = current
                .as_ref()
                .filter(|_| selection.physical)
                .map(|available| prepared.offline(body, available))
                .filter(|plan| !plan.physical);
            let core = selection.core;
            let current_core = fast.as_ref().and_then(|p| p.core).or(core);
            // Reserved callees precede their callers. A framed LLVM body
            // uses Runtime for every edge, including to an installed leaf.
            let mut dependent = prepared.installed;
            if !selection.physical || fast.is_some() {
                for edge in &prepared.calls {
                    check_cancel(cancel)?;
                    dependent |= requires_core[edge.target];
                }
            }
            let wire = u32::try_from(index).map_err(|_| invalid("function index exceeds u32"))?;
            let start = ir.len();
            let result = if let Some(fast) = fast {
                Function::emit(
                    &mut ir,
                    wire,
                    &graph,
                    selection,
                    Entry::General,
                    dependent,
                    cancel,
                )
                .and_then(|fp| {
                    Function::emit(
                        &mut ir,
                        wire,
                        &graph,
                        fast,
                        Entry::Current,
                        dependent,
                        cancel,
                    )
                    .map(|other| fp || other)
                })
            } else {
                Function::emit(
                    &mut ir,
                    wire,
                    &graph,
                    selection,
                    Entry::Public,
                    dependent,
                    cancel,
                )
            };
            match result {
                Ok(uses_fp) => {
                    floats |= uses_fp;
                    selected[index] = true;
                    requires_core[index] = dependent;
                    if let Some(available) = &mut current {
                        available[index] = current_core;
                    }
                    if sealed.is_none_or(|fixed| fixed[index]) {
                        cores[index] = core;
                    }
                }
                Err(error) if unsupported == Unsupported::Interpret && error.is_unsupported() => {
                    ir.truncate(start);
                }
                Err(error) => return Err(error),
            }
        }
    }
    // MSVC's CRT marker requests x87 setup and formatted I/O support.
    // The standalone x64 SSE2 image has neither dependency.
    if floats {
        ir.push_str("\n@_fltused = constant i32 0\n");
    }
    check_cancel(cancel)?;
    let updates = if sealed.is_some() {
        let count = selected.iter().filter(|&&flag| flag).count();
        let ty = "{i32, i32, ptr}";
        write!(ir,"\n@{RELOADABLE_TABLE} = constant {{i64, [{count} x {ty}]}} {{i64 {count}, [{count} x {ty}] [").unwrap();
        let mut comma = "";
        for (wire, &present) in selected.iter().enumerate() {
            check_cancel(cancel)?;
            if present {
                let flag = requires_core[wire];
                let symbol = static_symbol(wire as u32, flag);
                write!(
                    ir,
                    "{comma}\n  {ty} {{i32 {wire}, i32 {}, ptr @{symbol}}}",
                    u32::from(flag)
                )
                .unwrap();
                comma = ",";
            }
        }
        ir.push_str("\n]}, align 8\n");
        UpdateMode::Reloadable
    } else {
        UpdateMode::Static
    };
    Ok(Module {
        updates,
        ir,
        selected,
        requires_core,
    })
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
