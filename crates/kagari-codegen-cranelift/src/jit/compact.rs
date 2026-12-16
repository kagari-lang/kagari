//! In-process image compilation for verified Compact bodies.
mod abi;
mod banks;
mod column;
pub(crate) mod lower;
mod origins;
mod plan;

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;

#[cfg(feature = "jit-dump")]
use self::plan::Call;
use self::{
    lower::Definition,
    origins::{Maps, Output},
    plan::Expansion,
};
use super::CodeMemory;
#[cfg(feature = "jit-dump")]
use crate::dump::Recording;
use crate::{CraneliftBackend, internal_error, with_inline_stack_probes};
use cranelift_codegen::isa::TargetIsa;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::default_libcall_names;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::CompactJitCompiler, diagnostic::BackendCompileError};
use kagari_exec::jit::{JitBody, JitEntry, JitEntryFn, JitImage, JitScalarFn};
use std::{
    mem,
    sync::{Arc, Mutex},
};

// SAFETY: both entry and helper calls use the host C convention. The lowering
// writes the result and terminal PC on success, propagates faults as statuses,
// and bounds each generated frame before admitting the image. The
// image owns the finalized code; no runtime or argument pointer is retained.
unsafe impl CompactJitCompiler for CraneliftBackend {
    fn compile_jit(
        &self,
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, BackendCompileError> {
        check_cancel(cancel)?;
        let isa = compact_isa(&self.isa)?;
        let jit = JITBuilder::with_isa(isa, default_libcall_names());
        let mut owner = CodeMemory(Mutex::new(Some(JITModule::new(jit))));
        let module = owner
            .0
            .get_mut()
            .expect("exclusive owner")
            .as_mut()
            .expect("new owner");
        #[cfg(feature = "jit-dump")]
        // SAFETY: the default JITModule provider makes finalized pages readable.
        let module = &mut unsafe { Recording::new(module) }
            .map_err(|e| internal_error(format!("open diagnostic image {e}")))?;
        let mut entries = vec![None; bodies.len()];
        let (plans, tables) = plan::prepare(module, bodies, cancel)?;
        let mut maps = Maps::default();
        let mut reservations = Vec::new();
        let mut linkage = Vec::with_capacity(bodies.len());
        for (i, (body, mut plan)) in bodies.iter().zip(plans).enumerate() {
            check_cancel(cancel)?;
            if let Some(body) = body {
                #[cfg(feature = "jit-dump")]
                let core = plan.core.map(|t| t.id);
                #[cfg(feature = "jit-dump")]
                let routes = plan
                    .calls
                    .iter()
                    .map(|((pc, target), call)| {
                        let native = match call {
                            Call::Scalar | Call::Expand { .. } => None,
                            Call::Machine(target, ..) => Some(target.id),
                        };
                        (*pc, *target, native)
                    })
                    .collect::<Vec<_>>();
                // Expansions and calls reserved in the caller's bound
                // require a current binding even with no spare capacity.
                let children: Vec<_> = plan.reserved_children().collect();
                let general = (plan.expansion != Expansion::None || !children.is_empty())
                    .then(|| plan.general());
                if !children.is_empty() {
                    reservations.push((i, children));
                }
                maps.body = i as u32;
                let current = lower::define_linked(
                    module,
                    Output::Image(&mut maps),
                    body,
                    cancel,
                    &plan,
                    bodies,
                    &tables,
                )?;
                let base = general
                    .as_ref()
                    .map(|plan| {
                        check_cancel(cancel)?;
                        lower::define_linked(
                            module,
                            Output::Image(&mut maps),
                            body,
                            cancel,
                            plan,
                            bodies,
                            &tables,
                        )
                    })
                    .transpose()?;
                #[cfg(feature = "jit-dump")]
                module
                    .body(
                        i,
                        core,
                        current.id,
                        base.as_ref().map(|e| e.id),
                        body,
                        &routes,
                    )
                    .map_err(|e| internal_error(format!("write projected body {e}")))?;
                let export = plan.core.filter(|c| body.inherited && !c.framed());
                let suspended = if plan.can_suspend() {
                    body.ssa.suspended.clone()
                } else {
                    None
                };
                let imports = general.unwrap_or(plan).imports.into_boxed_slice();
                linkage.push((imports, export, suspended));
                entries[i] = Some((current, base));
            } else {
                linkage.push((Box::default(), None, None));
            }
        }
        reserve_children(&mut entries, reservations, cancel)?;
        check_cancel(cancel)?;
        module
            .finalize_definitions()
            .map_err(|e| internal_error(format!("finalize Compact JIT image: {e}")))?;

        let entries = entries
            .into_iter()
            .zip(linkage)
            .map(|(entry, (imports, export, suspended))| {
                let (current, general) = entry?;
                let resolve = |code: Definition| {
                    let bounds = code.bounds;
                    let pointer = module.get_finalized_function(code.id);
                    // SAFETY: both public entries have the JitEntryFn signature.
                    let function = unsafe { mem::transmute::<*const u8, JitEntryFn>(pointer) };
                    (
                        function,
                        bounds.stack_bytes as usize,
                        bounds.code_bytes as usize,
                    )
                };
                let scalar = export.map(|core| {
                    let pointer = module.get_finalized_function(core.id);
                    // SAFETY: the unframed core has the typed scalar signature.
                    let function = unsafe { mem::transmute::<*const u8, JitScalarFn>(pointer) };
                    (
                        function,
                        current.core_stack.expect("declared core") as usize,
                    )
                });
                // SAFETY: each bound includes that entry's adapter. Only
                // active invocations may reach an unguarded expansion.
                Some(unsafe {
                    let (function, stack, bytes) = resolve(current);
                    let entry = if let Some(general) = general {
                        let (base, bound, text) = resolve(general);
                        JitEntry::new(base, bound, text).with_current(function, stack, bytes)
                    } else {
                        JitEntry::new(function, stack, bytes)
                    };
                    entry.with_linkage(suspended, imports, scalar)
                })
            })
            .collect();
        check_cancel(cancel)?;
        let functions = maps.resolve(|id| module.get_finalized_function(id).addr());
        // SAFETY: entries are in body order. Each range uses the finalized
        // address and exact text and return offsets of its own definition.
        Ok(unsafe { JitImage::new(entries, Arc::new(owner)).with_functions(functions) })
    }
}

/// Unframed children cannot have surviving calls of their own. Add
/// the maximum simultaneous child requirement, excluding its C adapter.
/// Both public admission and the image's private divisor use this peak.
fn reserve_children(
    entries: &mut [Option<(Definition, Option<Definition>)>],
    reservations: Vec<(usize, Vec<usize>)>,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    for (i, children) in reservations {
        let mut peak = 0;
        for child in children {
            check_cancel(cancel)?;
            let stack = entries[child]
                .and_then(|(code, _)| code.core_stack)
                .ok_or_else(|| internal_error("missing reserved scalar core"))?;
            peak = peak.max(stack);
        }
        let (code, _) = entries[i].as_mut().expect("compiled caller");
        code.bounds.stack_bytes = code
            .bounds
            .stack_bytes
            .checked_add(peak)
            .ok_or_else(|| internal_error("reserved scalar stack bound overflow"))?;
    }
    Ok(())
}

fn compact_isa(isa: &Arc<dyn TargetIsa>) -> Result<Arc<dyn TargetIsa>, BackendCompileError> {
    // These are the native ABIs covered by the generated stack bound.
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        return Err(BackendCompileError::unsupported(
            "Compact JIT requires x86-64 or AArch64",
        ));
    }
    if !cfg!(windows) {
        return Ok(isa.clone());
    }

    with_inline_stack_probes(isa.as_ref()).map_err(|e| internal_error(e.to_string()))
}

pub(crate) fn check_cancel(cancel: &CancellationToken) -> Result<(), BackendCompileError> {
    cancel
        .check()
        .map_err(|_| internal_error("Compact native compilation cancelled"))
}
