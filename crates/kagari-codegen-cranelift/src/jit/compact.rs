//! J01 image compilation for checked Compact scalar bodies.
mod lower;

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;

use super::CodeMemory;
use crate::{CraneliftBackend, internal_error};
use cranelift_codegen::{
    isa::{Builder as IsaBuilder, TargetIsa},
    settings::{self, Configurable, Flags},
};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::default_libcall_names;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::CompactJitCompiler, diagnostic::BackendCompileError};
use kagari_exec::jit::{JitEntry, JitEntryFn, JitImage, ScalarBody};
use std::{
    mem,
    sync::{Arc, Mutex},
};

// SAFETY: both entry and helper calls use the host C convention. The lowering
// publishes a result only after a successful return poll, propagates faults as
// statuses, and bounds each generated frame before admitting the image. The
// image owns the finalized code; no runtime or argument pointer is retained.
unsafe impl CompactJitCompiler for CraneliftBackend {
    fn compile_jit(
        &self,
        bodies: &[Option<ScalarBody>],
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
        let mut entries = Vec::with_capacity(bodies.len());
        for body in bodies {
            check_cancel(cancel)?;
            let entry = body
                .as_ref()
                .map(|body| lower::define(module, body, cancel))
                .transpose()?;
            entries.push(entry);
        }
        check_cancel(cancel)?;
        module
            .finalize_definitions()
            .map_err(|e| internal_error(format!("finalize Compact JIT image: {e}")))?;

        let entries = entries
            .into_iter()
            .map(|entry| {
                let (id, stack_bytes) = entry?;
                let pointer = module.get_finalized_function(id);
                // SAFETY: `define` gives every finalized entry the JitEntryFn
                // signature and measures a bound for that exact machine frame.
                Some(unsafe {
                    let function = mem::transmute::<*const u8, JitEntryFn>(pointer);
                    JitEntry::new(function, stack_bytes)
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

    // Windows grows the stack through its guard page. Enable inline probing for
    // this image only; neither an out-of-line probe nor a probe as admission is
    // part of the Compact JIT ABI.
    let mut settings = settings::builder();
    for flag in isa.flags().iter() {
        settings
            .set(flag.name, &flag.value_string())
            .map_err(|e| internal_error(format!("copy Compact JIT setting: {e}")))?;
    }
    settings
        .enable("enable_probestack")
        .map_err(|e| internal_error(format!("enable Compact JIT stack probes: {e}")))?;
    settings
        .set("probestack_strategy", "inline")
        .map_err(|e| internal_error(format!("set Compact JIT probe strategy: {e}")))?;
    IsaBuilder::from_target_isa(isa.as_ref())
        .finish(Flags::new(settings))
        .map_err(|e| internal_error(format!("configure Compact JIT ISA: {e}")))
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), BackendCompileError> {
    cancel
        .check()
        .map_err(|_| internal_error("Compact JIT compilation cancelled"))
}
