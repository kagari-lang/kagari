//! In-process image compilation for verified Compact bodies.
mod abi;
mod banks;
mod column;
pub(crate) mod lower;
mod origins;
mod plan;
mod stack;

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;

use self::{
    lower::Definition,
    origins::{Maps, Output},
    plan::{Compilation, Plan},
};
use super::{CodeMemory, text::TextMemory};
#[cfg(feature = "jit-dump")]
use crate::dump::Recording;
use crate::{CraneliftBackend, internal_error, with_inline_stack_probes};
use cranelift_codegen::{CodegenError, Context, isa::TargetIsa};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Module, ModuleError, ModuleReloc, default_libcall_names};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::graph::{Binding, Graph, OptConfig, Poll},
    compact::{CompactJitCompiler, check_cancel},
    diagnostic::BackendCompileError,
};
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::jit::{
    JitBody, JitCore, JitEntry, JitEntryFn, JitImage, JitInstruction, JitLeafFn, JitTargets,
};
use std::{
    mem,
    sync::{Arc, Mutex, atomic::Ordering},
};

// SAFETY: both entry and helper calls use the host C convention. The lowering
// writes the result and terminal PC on success, propagates faults as statuses,
// and bounds each generated frame before admitting the image. The
// image owns the finalized code; no runtime or argument pointer is retained.
unsafe impl CompactJitCompiler for CraneliftBackend {
    fn compile_jit(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        cancel: &CancellationToken,
    ) -> Result<JitImage, BackendCompileError> {
        check_cancel(cancel)?;
        if targets.end() > bodies.len() {
            return Err(internal_error("JIT target range exceeds input"));
        }
        #[cfg(feature = "jit-call-controls")]
        let _compile = timing::span("compile_jit");
        let graph = {
            #[cfg(feature = "jit-call-controls")]
            let _graph = timing::span("graph");
            let config = OptConfig::default();
            if self.optimize_jit {
                Graph::optimized(bodies, config, Binding::Current, cancel)?
            } else {
                Graph::new(bodies, config, cancel)?
            }
        };
        #[cfg(feature = "jit-dump")]
        let projected = bodies;
        let bodies = graph.bodies();
        let isa = compact_isa(&self.isa)?;
        let mut maps = Maps::default();
        let text = TextMemory::new(isa.function_alignment().preferred, maps.header.clone());
        let mut jit = JITBuilder::with_isa(isa, default_libcall_names());
        jit.memory_provider(Box::new(text));
        let mut owner = CodeMemory(Mutex::new(Some(JITModule::new(jit))));
        let module = owner
            .0
            .get_mut()
            .expect("exclusive owner")
            .as_mut()
            .expect("new owner");
        #[cfg(feature = "jit-dump")]
        // SAFETY: TextMemory delegates publication to the readable system provider.
        let module = &mut unsafe { Recording::new(module) }
            .map_err(|e| internal_error(format!("open diagnostic image {e}")))?;
        let compilation = {
            #[cfg(feature = "jit-call-controls")]
            let _scheduling = timing::span("scheduling");
            plan::prepare(module, &graph, targets, self.optimize_jit, cancel)?
        };
        let Some(compilation) = compilation else {
            check_cancel(cancel)?;
            return Ok(JitImage::proof_skipped(bodies.len(), Arc::new(owner)));
        };
        let mut entries = vec![None; bodies.len()];
        // Definitions are serial. Reset between bodies and adapters, then
        // release allocator storage before finalizing the image.
        let mut context = module.make_context();
        for (i, (body, plan)) in bodies.iter().zip(&compilation.plans).enumerate() {
            check_cancel(cancel)?;
            if (plan.emit || plan.general_only)
                && let Some(body) = body
            {
                #[cfg(feature = "jit-dump")]
                let core = plan.core.map(|t| t.id);
                #[cfg(feature = "jit-dump")]
                let routes = plan
                    .calls
                    .iter()
                    .map(|((pc, target), call)| {
                        let route = if call.0.framed() { "framed" } else { "leaf" };
                        (*pc, *target, route, Some(call.0.id))
                    })
                    .collect::<Vec<_>>();
                // Capacity admits a frame, not the compiled target. A
                // rebound entry must also drop checked private edges.
                let fallback = graph.fallback(i);
                let general = plan.general_only
                    || plan.public
                        && (fallback.is_some() || plan.installed || !plan.calls.is_empty());
                maps.body =
                    u32::try_from(i).map_err(|_| internal_error("JIT body index overflow"))?;
                maps.runtime_body = u32::try_from(JitBody::runtime_origin(bodies, i))
                    .map_err(|_| internal_error("JIT runtime body index overflow"))?;
                let current = if plan.emit {
                    // A linked core and its C adapter are two separate definitions,
                    // not an additional standalone current entry.
                    #[cfg(feature = "jit-call-controls")]
                    let _current = plan.core.is_none().then(|| timing::span("current"));
                    lower::define_linked(
                        module,
                        Output::Image(&mut maps),
                        body,
                        cancel,
                        plan,
                        &mut context,
                        &compilation,
                    )?
                } else {
                    None
                };
                #[cfg(feature = "jit-call-controls")]
                if let Some(current) = current
                    && plan.core.is_none()
                {
                    timing::count("current_bytes", current.code_bytes as usize);
                }
                let base = general
                    .then(|| {
                        check_cancel(cancel)?;
                        #[cfg(feature = "jit-call-controls")]
                        let _general = timing::span("general");
                        lower::define_linked(
                            module,
                            Output::Image(&mut maps),
                            fallback.unwrap_or(body),
                            cancel,
                            &Plan {
                                skip_egraph: plan.skip_egraph,
                                may_bind: plan.may_bind,
                                ..Plan::new(
                                    plan.direct_heap,
                                    fallback.map_or(plan.has_polls, |source| {
                                        Poll::sites(source).next().is_some()
                                    }),
                                    Default::default(),
                                )
                            },
                            &mut context,
                            &compilation,
                        )?
                        .ok_or_else(|| internal_error("missing general C entry"))
                    })
                    .transpose()?;
                #[cfg(feature = "jit-call-controls")]
                if let Some(base) = base {
                    timing::count("general_bytes", base.code_bytes as usize);
                }
                #[cfg(feature = "jit-dump")]
                module
                    .body(
                        i,
                        core,
                        current.map(|e| e.id),
                        base.as_ref().map(|e| e.id),
                        body,
                        format_args!("planned {routes:?}"),
                    )
                    .map_err(|e| internal_error(format!("write projected body {e}")))?;
                entries[i] = Some((current, base));
            }
        }
        drop(context);
        #[cfg(feature = "jit-call-controls")]
        let _finalize = timing::span("finalize");
        let Compilation {
            plans, stack_table, ..
        } = compilation;
        let evidence = mem::take(&mut maps.stack);
        let peaks = evidence.solve(cancel)?;
        let stack_bytes = stack::publish(module, stack_table, &peaks)?;
        check_cancel(cancel)?;
        module
            .finalize_definitions()
            .map_err(|e| internal_error(format!("finalize Compact JIT image: {e}")))?;

        // SAFETY: TextMemory retains readable finalized allocations through
        // the image lease. No module can be invoked before this join succeeds.
        unsafe { evidence.verify(|id| module.get_finalized_function(id), cancel)? };
        drop(evidence);
        let peak = |id: FuncId| peaks[id.as_u32() as usize] as usize;
        let mut cores = Vec::new();
        let entries = entries
            .into_iter()
            .zip(bodies.iter().zip(plans))
            .enumerate()
            .map(|(index, (entry, (body, mut plan)))| {
                let Some((current, general)) = entry else {
                    return Ok(None);
                };
                check_cancel(cancel)?;
                let mut assumptions = mem::take(&mut plan.assumptions);
                if let Some(core) = plan.core {
                    cores.push(JitCore {
                        body: index,
                        start: module.get_finalized_function(core.id).addr(),
                        stack_bytes: peak(core.id),
                        assumptions: mem::take(&mut assumptions),
                    });
                }
                let body = body.as_ref().expect("compiled body");
                let export = plan
                    .core
                    .filter(|c| plan.public && body.export_leaf.is_some() && !c.framed());
                let local_roots = body.ssa.local_roots.as_ref().map(|facts| facts.map.clone());
                let resolve = |code: Definition| {

                    let pointer = module.get_finalized_function(code.id);
                    // SAFETY: both public entries have the JitEntryFn signature.
                    let function = unsafe { mem::transmute::<*const u8, JitEntryFn>(pointer) };
                    (function, peak(code.id), code.code_bytes as usize)
                };
                let Some(current) = current else {
                    let Some(general) = general else { return Ok(None); };
                    let (function, stack, bytes) = resolve(general);
                    // SAFETY: the standalone general has no private routes or exports.
                    return Ok(Some(unsafe {
                        JitEntry::general_only(function, stack, bytes).with_linkage(local_roots, None)
                    }));
                };
                let leaf = export.map(|core| {
                    let pointer = module.get_finalized_function(core.id);
                    // SAFETY: the unframed core has the typed leaf signature.
                    let function = unsafe { mem::transmute::<*const u8, JitLeafFn>(pointer) };
                    (function, peak(core.id))
                });
                // SAFETY: each bound includes that entry's adapter. Only
                // invocations with current bindings may use an expansion.
                // The graph and final routes cover the entire private core.
                Ok(Some(unsafe {
                    let (function, stack, bytes) = resolve(current);
                    let entry = if let Some(general) = general {
                        let (base, bound, text) = resolve(general);
                        // A retained frame cannot publish private children or
                        // attribute an inlined receiver trap to the adopted image.
                        let scopes = &body.ssa.working.scopes;
                        let retained = (!scopes.is_empty() || !plan.calls.is_empty())
                            && plan.calls.iter().all(|(_, route)| !route.0.framed())
                            && scopes.iter().all(|scope| scope.inputs.is_none())
                            // The allocation ABI has only the caller's epoch.
                            // A retained parent cannot lend it to an adopted child.
                            && !body.blocks.iter().flat_map(|b| &b.instructions).any(|op| {
                                let pc = match op {
                                    // A private closure trap needs an active caller
                                    // to resolve its dynamic receiver's origin.
                                    JitInstruction::Dispatch(_) => return true,
                                    JitInstruction::Direct(call) if call.captures.is_some() => return true,
                                    JitInstruction::Allocate(plan) => plan.site.pc,
                                    JitInstruction::Construct(site) => site.pc,
                                    _ => return false,
                                };
                                body.ssa.working.scope(pc as usize).is_some()
                            });
                        JitEntry::new(base, bound, text)
                            .with_current(function, stack, bytes, retained)
                    } else {
                        JitEntry::new(function, stack, bytes)
                    };
                    #[cfg(feature = "jit-dump")]
                    let entry = {
                        let mut entry = entry;
                        entry.direct_decisions = plan.decisions(projected, index, body);
                        entry
                    };
                    entry
                        .with_linkage(local_roots, leaf)
                        .with_assumptions(assumptions)
                }))
            })
            .collect::<Result<Vec<_>, BackendCompileError>>()?;
        check_cancel(cancel)?;
        let functions = maps.resolve(|id| module.get_finalized_function(id).addr());

        // SAFETY: entries are in body order. Each range uses the finalized
        // address and exact text and return offsets of its own definition.
        Ok(unsafe {
            JitImage::new(entries, Arc::new(owner))
                .with_cores(cores)
                .with_functions(functions)
                .with_stack_checks(stack_bytes)
        })
    }
}

// For a loop the linker needs the final label offset before the
// synchronous text allocation. Leave every other definition to JITModule.
trait Link: Module {
    fn define_loop(
        &mut self,
        id: FuncId,
        ctx: &mut Context,
        maps: &Maps,
    ) -> Result<(), Box<ModuleError>> {
        ctx.compile(self.isa(), &mut Default::default())
            .map_err(ModuleError::from)?;
        let code = ctx.compiled_code().expect("just compiled");
        // Match JITModule's rejection before publishing raw bytes.
        if code.constants.is_some() {
            return Err(ModuleError::Compilation(CodegenError::Unsupported(
                "JIT requires an inline constant pool".into(),
            ))
            .into());
        }
        let buffer = &code.buffer;
        let offset = buffer
            .get_srclocs_sorted()
            .iter()
            .find(|span| Some(span.loc.as_abs()) == maps.label)
            .map_or(0, |span| span.start);
        let relocs = buffer
            .relocs()
            .iter()
            .map(|reloc| ModuleReloc::from_mach_reloc(reloc, &ctx.func, id))
            .collect::<Vec<_>>();
        maps.header.store(offset, Ordering::Relaxed);
        // Raw definitions omit Wasmtime exception tables. Kagari uses
        // explicit statuses and resolves its own relocated ranges.
        let result =
            self.define_function_bytes(id, u64::from(buffer.min_alignment), buffer.data(), &relocs);
        maps.header.store(0, Ordering::Relaxed);
        result.map_err(Box::new)
    }
}

impl Link for JITModule {}

#[cfg(feature = "jit-dump")]
impl Link for Recording<'_> {
    fn define_loop(
        &mut self,
        id: FuncId,
        ctx: &mut Context,
        maps: &Maps,
    ) -> Result<(), Box<ModuleError>> {
        self.record(id, ctx, |module, ctx| module.define_loop(id, ctx, maps))
    }
}

fn compact_isa(isa: &Arc<dyn TargetIsa>) -> Result<Arc<dyn TargetIsa>, BackendCompileError> {
    // These are the native ABIs covered by the generated stack bound.
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        return Err(BackendCompileError::unsupported(
            "Compact JIT requires x86-64 or AArch64",
        ));
    }
    if !isa.flags().preserve_frame_pointers() {
        return Err(BackendCompileError::unsupported(
            "Compact JIT requires preserved frame pointers",
        ));
    }
    // A signed LR is not a return PC. Never silently disable target signing.
    if cfg!(target_arch = "aarch64")
        && isa
            .isa_flags()
            .iter()
            .any(|flag| flag.name == "sign_return_address" && flag.as_bool() == Some(true))
    {
        return Err(BackendCompileError::unsupported(
            "Compact JIT stack maps require unsigned return addresses",
        ));
    }
    if !cfg!(windows) {
        return Ok(isa.clone());
    }

    with_inline_stack_probes(isa.as_ref()).map_err(|e| internal_error(e.to_string()))
}
