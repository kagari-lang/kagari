//! Lower sealed MIR bodies to a fresh Compact program or a local patch.

mod assembly;
mod debug;
mod function;
mod fusion;
mod layout;
mod liveness;
mod metadata;
#[cfg(feature = "source")]
pub(crate) mod replace;
mod slots;

#[cfg(all(test, feature = "source"))]
mod tests;

use self::{
    function::Optimization,
    metadata::{Links, ModuleTables, Origins},
};
use kagari_base::{
    cancellation::CancellationToken, observe, parallel::try_for_each_ordered, span::Span,
};
use kagari_bytecode::{
    patch::{Directory, Patch},
    program::{CompactProgram, ModuleRef},
    word::EncodeError,
};
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_mir::{
    function::MirFunction,
    passes::OptLevel,
    program::{MirChanges, VerifiedMirProgram},
};
use std::{mem, num::NonZeroUsize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EmitError {
    #[error("compact emission cancelled")]
    Cancelled,
    #[error("{problem} in {function:?} at {span:?}")]
    Function {
        function: Box<ConcreteFunctionIdentity>,
        span: Span,
        problem: FunctionError,
    },
    #[error("unsupported compact metadata: {0}")]
    UnsupportedMetadata(&'static str),
    #[error(transparent)]
    Limit(#[from] EncodeError),
}

#[derive(Debug, Error)]
pub enum FunctionError {
    #[error("unsupported compact operation: {0}")]
    Unsupported(&'static str),
    #[error("source origin does not match its document or declaration in the MIR manifest")]
    SourceOrigin,
    #[error(transparent)]
    Encoding(#[from] EncodeError),
}

/// Emit the compact subset, including named async functions and single-level
/// Host fields, with fresh exact-typed slots and dense global function IDs.
/// The result carries projected update evidence but must
/// still pass independent compact verification before execution.
///
/// Returns an error for unsupported MIR, encoding limits, invalid origin
/// mappings or update projection, and cooperative cancellation.
pub fn emit(
    mir: &VerifiedMirProgram,
    cancel: &CancellationToken,
) -> Result<CompactProgram, EmitError> {
    emit_with_level(mir, OptLevel::None, cancel)
}

/// Emit the same subset as [`emit`], without rerunning MIR passes.
/// Arithmetic semantics always come from the verified program.
/// `None` uses fresh slots without fusion; `Debug` reuses exact-typed SSA slots.
/// `Release` also selects typed integer immediates, literal switches, and verified
/// compare-branch and induction-tail patterns. Named locals retain watch ranges
/// over dedicated slots regardless of emission level.
///
/// Returns the same errors as [`emit`]. Independently verify the result before
/// execution.
pub fn emit_with_level(
    mir: &VerifiedMirProgram,
    level: OptLevel,
    cancel: &CancellationToken,
) -> Result<CompactProgram, EmitError> {
    emit_with_jobs(mir, level, NonZeroUsize::MIN, cancel)
}

/// Emit a complete application with a caller-supplied worker bound.
/// Number shared wrappers before workers build independent module tables.
pub fn emit_with_jobs(
    mir: &VerifiedMirProgram,
    level: OptLevel,
    jobs: NonZeroUsize,
    cancel: &CancellationToken,
) -> Result<CompactProgram, EmitError> {
    check_cancel(cancel)?;
    let _stage = observe::span("compact.emit");
    let mut links = Links::new(mir, None, cancel)?;
    let mut program = lower(&links, level, jobs, cancel)?;
    links.close(&mut program, cancel)?;
    Ok(program)
}

/// A portable change and its patch-local direct edges. Only a checked
/// source transaction can vouch for the pair. Encoding the patch alone
/// carries no evidence of new edges.
pub struct EmittedPatch {
    pub patch: Patch,
    /// Sorted supplier ordinals for each module in the original emission.
    pub dependencies: Vec<Vec<ModuleRef>>,
}

/// Emit only the changed MIR bodies and definitions. References are local
/// operands resolved against this installation by independent patch verification.
/// Returns the same errors as [`emit`] and rejects unresolved installed references.
pub fn emit_patch(
    mir: &MirChanges,
    base: &Directory,
    level: OptLevel,
    cancel: &CancellationToken,
) -> Result<EmittedPatch, EmitError> {
    check_cancel(cancel)?;
    let _stage = observe::span("compact.patch");
    let mut links = Links::new(mir, Some(base), cancel)?;
    let mut fragment = lower(&links, level, NonZeroUsize::MIN, cancel)?;
    links.close(&mut fragment, cancel)?;
    links.finish_patch(fragment, cancel)
}

// This scratch product contains only supplied bodies. In patch mode, operands
// may also name installed references and the fragment cannot run on its own.
fn lower(
    links: &Links<'_>,
    level: OptLevel,
    jobs: NonZeroUsize,
    cancel: &CancellationToken,
) -> Result<CompactProgram, EmitError> {
    let _stage = observe::span("compact.lower");
    let mir = links.mir;
    let origins = Origins::new(mir.update_evidence().source_manifest.as_ref(), cancel)?;
    let mut functions = Vec::with_capacity(*links.first_slots.last().expect("end slot"));
    let mut modules = Vec::with_capacity(mir.modules().len());
    let mut foreign = Vec::new();
    let workers = try_for_each_ordered(
        jobs,
        mir.modules().iter().enumerate(),
        |_: &mut (), (index, module)| {
            check_cancel(cancel)?;
            let mut tables = ModuleTables::new(module, cancel)?;
            let first = links.first_slots[index];
            let mut local = Vec::with_capacity(links.first_slots[index + 1] - first);
            for function in &module.functions {
                check_cancel(cancel)?;
                // A shared wrapper may already belong to an earlier module or
                // an earlier function of this same module.
                let slot = links.function_ref(index, function.id).index();
                if slot.checked_sub(first) != Some(local.len()) {
                    continue;
                }
                let optimization = match level {
                    OptLevel::None => Optimization::None,
                    OptLevel::Debug | OptLevel::Release => Optimization::Reuse {
                        fuse: level == OptLevel::Release,
                    },
                };
                local.push(function::lower(
                    function,
                    index,
                    links,
                    &origins,
                    &mut tables,
                    optimization,
                    cancel,
                )?);
            }
            let refs = mem::take(&mut tables.foreign);
            let module = links.module(module, tables, cancel)?;
            Ok::<_, EmitError>((index, local, module, refs))
        },
        |(index, local, module, refs)| {
            check_cancel(cancel)?;
            if !refs.is_empty() {
                foreign.push((index, refs));
            }
            functions.extend(local);
            modules.push(module);
            Ok(())
        },
    )?;
    observe::peak("compact.workers", workers);
    links.direct_edges(&mut modules, &mut functions, foreign, cancel)?;
    if observe::enabled() {
        observe::count("compact.functions", functions.len());
        observe::count(
            "compact.words",
            functions.iter().map(|function| function.words.len()).sum(),
        );
    }
    Ok(CompactProgram {
        overflow: mir.overflow(),
        root: links.module_ref(mir.root()),
        modules,
        functions,
        entry: None,
        source_manifest: links.diagnostics()?,
        reflection: None,
        reload: None,
    })
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), EmitError> {
    cancel.check().map_err(|_| EmitError::Cancelled)
}

fn function_error(
    function: &MirFunction,
    span: Span,
    problem: impl Into<FunctionError>,
) -> EmitError {
    EmitError::Function {
        function: Box::new(function.instance.clone()),
        span,
        problem: problem.into(),
    }
}

fn check_limit(count: usize, limit: usize, resource: &'static str) -> Result<(), EncodeError> {
    if count > limit {
        return Err(EncodeError::CompileLimitExceeded {
            resource,
            min: 0,
            limit,
        });
    }
    Ok(())
}
