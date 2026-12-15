//! In-process image compilation for verified Compact bodies.
mod abi;
mod banks;
mod column;
pub(crate) mod lower;
mod plan;

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;

#[cfg(feature = "jit-dump")]
use self::plan::Call;
use super::CodeMemory;
#[cfg(feature = "jit-dump")]
use crate::dump::Recording;
use crate::{CraneliftBackend, internal_error, with_inline_stack_probes};
use cranelift_codegen::isa::TargetIsa;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::default_libcall_names;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::CompactJitCompiler, diagnostic::BackendCompileError};
use kagari_exec::jit::{JitBody, JitEntry, JitEntryFn, JitImage};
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
        for (i, (body, plan)) in bodies.iter().zip(plans).enumerate() {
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
                            Call::Expand { .. } => None,
                            Call::Machine(target, ..) => Some(target.id),
                        };
                        (*pc, *target, native)
                    })
                    .collect::<Vec<_>>();
                let entry =
                    lower::define_linked(module, None, body, cancel, plan, bodies, &tables)?;
                #[cfg(feature = "jit-dump")]
                module
                    .body(i, core, entry.0, body, &routes)
                    .map_err(|e| internal_error(format!("write projected body {e}")))?;
                entries[i] = Some(entry);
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
                // signature and measures a bound including any adapter on the entry path.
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
