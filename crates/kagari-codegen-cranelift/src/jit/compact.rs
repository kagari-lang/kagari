//! In-process image compilation for verified Compact bodies.
pub(crate) mod lower;

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;

use super::CodeMemory;
use crate::{CraneliftBackend, internal_error, with_inline_stack_probes};
use cranelift_codegen::isa::TargetIsa;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Module, default_libcall_names};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::CompactJitCompiler, diagnostic::BackendCompileError};
use kagari_exec::jit::{JitBody, JitEntry, JitEntryFn, JitImage, JitInstruction};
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
        let signature = lower::signature(module);
        let mut entries = vec![None; bodies.len()];
        let mut targets = Vec::with_capacity(bodies.len());
        let mut overflow = None;
        for body in bodies {
            check_cancel(cancel)?;
            let Some(body) = body else {
                targets.push(None);
                continue;
            };
            if *overflow.get_or_insert(body.overflow) != body.overflow {
                return Err(internal_error("mixed integer policies in one JIT image"));
            }
            let id = module
                .declare_anonymous_function(&signature)
                .map_err(|e| internal_error(e.to_string()))?;
            let mut literals = None;
            for op in body.blocks.iter().flat_map(|b| &b.instructions) {
                check_cancel(cancel)?;
                if let JitInstruction::Literal { owner, .. } = op {
                    // All literal indices in a verified body share one owner.
                    literals = Some(*owner);
                    break;
                }
            }
            targets.push(Some(Target { id, literals }));
        }
        for (i, body) in bodies.iter().enumerate() {
            check_cancel(cancel)?;
            if let Some(body) = body {
                entries[i] = Some(lower::define_linked(
                    module,
                    None,
                    body,
                    cancel,
                    targets[i].map(|t| t.id),
                    &targets,
                    bodies,
                )?);
            }
        }
        check_cancel(cancel)?;
        module
            .finalize_definitions()
            .map_err(|e| internal_error(format!("finalize Compact JIT image: {e}")))?;

        let entries = entries
            .into_iter()
            .map(|entry| {
                let (id, body) = entry?;
                let pointer = module.get_finalized_function(id);
                // SAFETY: `define` gives every finalized entry the JitEntryFn
                // signature and measures a bound for that exact machine frame.
                Some(unsafe {
                    let function = mem::transmute::<*const u8, JitEntryFn>(pointer);
                    JitEntry::new(
                        function,
                        body.stack_bytes as usize,
                        body.code_bytes as usize,
                    )
                })
            })
            .collect();
        check_cancel(cancel)?;
        // SAFETY: entries are in body order and only reference this owner's code.
        Ok(unsafe { JitImage::new(entries, Arc::new(owner)) })
    }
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

#[derive(Clone, Copy)]
struct Target {
    id: FuncId,
    literals: Option<u32>,
}
