//! Internal machine entries use the platform register convention with
//! two word results. Rust only calls the ordinary C entry adapter.
use super::check_cancel;
use crate::internal_error;
use cranelift_codegen::{
    Context, RelocTarget,
    ir::{self, AbiParam, InstBuilder, MemFlagsData, Signature, types},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{diagnostic::BackendCompileError, object::ObjectBody};
use kagari_exec::{
    abi::native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
    jit::{DirectCall, JitBody, JitInstruction, JitVmCtx, ScalarTerminator},
};
use std::{iter::repeat_n, mem::offset_of, slice};

/// A declaration in one JIT module. A bank window carries wider calls
/// and loop inputs. A small acyclic entry can take all its scalar words
/// in registers, even with the context and credit on Win64.
#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) id: FuncId,
    pub(super) literals: Option<u32>,
    pub(super) words: Option<usize>,
    loop_candidate: bool,
}

pub(super) fn has_loop(body: &JitBody) -> bool {
    body.blocks.iter().any(|b| {
        matches!(
            b.terminator,
            ScalarTerminator::Jump { poll: Some(_), .. } | ScalarTerminator::ForLoop { .. }
        )
    })
}

pub(super) fn declare(
    module: &mut impl Module,
    bodies: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<Vec<Option<Target>>, BackendCompileError> {
    let mut targets = vec![None; bodies.len()];
    let mut overflow = None;
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        let Some(body) = body else { continue };
        if *overflow.get_or_insert(body.overflow) != body.overflow {
            return Err(internal_error("mixed integer policies in one JIT image"));
        }
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            check_cancel(cancel)?;
            for site in direct_sites(op) {
                let Some(Some(child)) = bodies.get(site.target) else {
                    continue;
                };
                if targets[site.target].is_none() {
                    targets[site.target] = Some(declare_core(module, child, cancel)?);
                }
                // Expansion can move a loop into a caller with no back
                // edge of its own. Keep the C result pointer out of it.
                if targets[i].is_none() && targets[site.target].is_some_and(|t| t.loop_candidate) {
                    targets[i] = Some(declare_core(module, body, cancel)?);
                }
            }
        }
    }
    Ok(targets)
}

fn declare_core(
    module: &mut impl Module,
    child: &JitBody,
    cancel: &CancellationToken,
) -> Result<Target, BackendCompileError> {
    let mut literals = None;
    for op in child.blocks.iter().flat_map(|b| &b.instructions) {
        check_cancel(cancel)?;
        if let JitInstruction::Literal { owner, .. } = op {
            // All verified indices in a body belong to one table.
            literals = Some(*owner);
            break;
        }
    }
    // A long-lived precolored argument can force moves on every back edge.
    let has_loop = has_loop(child);
    let words = (child.param_count <= 2 && !has_loop).then_some(child.param_count);
    // One-hop cost hint only. Region selection owns the actual decision.
    let loop_candidate = !EXECUTION_CANCELLATION
        && has_loop
        && !child
            .blocks
            .iter()
            .any(|b| matches!(b.terminator, ScalarTerminator::ForLoop { .. }));
    let mut sig = module.make_signature();
    let ptr = module.target_config().pointer_type();
    sig.params.extend([ptr, types::I64].map(AbiParam::new));
    match words {
        Some(n) => sig.params.extend(repeat_n(AbiParam::new(types::I64), n)),
        None => sig.params.push(AbiParam::new(ptr)),
    }
    sig.returns.extend([AbiParam::new(types::I64); 2]);
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| internal_error(e.to_string()))?;
    Ok(Target {
        id,
        words,
        literals,
        loop_candidate,
    })
}

pub(super) fn signature(module: &impl Module) -> Signature {
    let mut signature = module.make_signature();
    signature
        .params
        .extend([AbiParam::new(module.target_config().pointer_type()); 3]);
    signature.returns.push(AbiParam::new(types::I32));
    signature
}

pub(super) fn direct_sites(instruction: &JitInstruction) -> &[DirectCall] {
    match instruction {
        JitInstruction::Direct(site) => slice::from_ref(site.as_ref()),
        JitInstruction::Dispatch(group) => group,
        _ => &[],
    }
}

pub(super) fn credit(builder: &mut FunctionBuilder, ctx: ir::Value) -> ir::Value {
    builder.ins().load(
        types::I64,
        MemFlagsData::trusted(),
        ctx,
        offset_of!(JitVmCtx, capacity) as i32,
    )
}

pub(super) fn publish(b: &mut FunctionBuilder, ctx: ir::Value, pc: ir::Value) {
    b.ins().store(
        MemFlagsData::trusted(),
        pc,
        ctx,
        offset_of!(JitVmCtx, return_pc) as i32,
    );
    let ok = b.ins().iconst(types::I32, i64::from(JIT_STATUS_OK));
    b.ins().return_(&[ok]);
}

/// The second word is a verified u32 return PC on success. A nonzero
/// status occupies the high half on failure and preserves all i32 bits.
pub(super) fn status(b: &mut FunctionBuilder, code: ir::Value) -> ir::Value {
    let high = b.ins().ushr_imm_u(code, 32);
    b.ins().ireduce(types::I32, high)
}

pub(super) fn adapter(
    module: &mut impl Module,
    body: &JitBody,
    core: Target,
    inner: ObjectBody,
) -> Result<(FuncId, ObjectBody), BackendCompileError> {
    let mut context = module.make_context();
    context.func.signature = signature(module);
    let id = module
        .declare_anonymous_function(&context.func.signature)
        .map_err(|e| internal_error(e.to_string()))?;
    let function = module.declare_func_in_func(core.id, &mut context.func);
    let mut front = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut context.func, &mut front);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let [ctx, args, out] = *b.block_params(entry).first_chunk::<3>().expect("C entry");
    let available = credit(&mut b, ctx);
    let mut inputs = vec![ctx, available];
    if let Some(words) = core.words {
        for i in 0..words {
            inputs.push(
                b.ins()
                    .load(types::I64, MemFlagsData::trusted(), args, i as i32 * 8),
            );
        }
    } else {
        inputs.push(args);
    }
    let call = b.ins().call(function, &inputs);
    let [bits, code] = *b
        .inst_results(call)
        .first_chunk::<2>()
        .expect("machine result");
    let error = b.create_block();
    let ok = b.create_block();
    b.set_cold_block(error);
    let failure = status(&mut b, code);
    b.ins().brif(failure, error, &[], ok, &[]);
    b.switch_to_block(error);
    b.ins().return_(&[failure]);
    b.switch_to_block(ok);
    if body.blocks.iter().any(|block| {
        matches!(
            block.terminator,
            ScalarTerminator::Return { value: Some(_), .. }
        )
    }) {
        b.ins().store(MemFlagsData::trusted(), bits, out, 0);
    }
    publish(&mut b, ctx, code);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    let wrapper = emit(module, context, id, false)?;
    let stack_bytes = inner
        .stack_bytes
        .checked_add(wrapper.stack_bytes)
        .ok_or_else(|| internal_error("adapter stack bound overflow"))?;
    let code_bytes = inner
        .code_bytes
        .checked_add(wrapper.code_bytes)
        .ok_or_else(|| internal_error("adapter text bound overflow"))?;
    Ok((
        id,
        ObjectBody {
            stack_bytes,
            code_bytes,
        },
    ))
}

pub(super) fn emit(
    module: &mut impl Module,
    mut context: Context,
    id: FuncId,
    exported: bool,
) -> Result<ObjectBody, BackendCompileError> {
    module
        .define_function(id, &mut context)
        .map_err(|e| internal_error(format!("define Compact native body: {e}")))?;
    let code = context
        .compiled_code()
        .ok_or_else(|| internal_error("compiled Compact native code unavailable"))?;
    // All AOT helper calls go through the context. Do not publish code needing
    // external symbols, including libcalls introduced by machine lowering.
    if exported
        && let Some(reloc) = code
            .buffer
            .relocs()
            .iter()
            .find(|reloc| matches!(reloc.target, RelocTarget::ExternalName(_)))
    {
        let target = reloc.target.display(Some(&context.func.params));
        return Err(internal_error(format!(
            "unexpected Compact AOT relocation: {target}"
        )));
    }
    let layout = code
        .buffer
        .frame_layout()
        .ok_or_else(|| internal_error("compiled Compact native frame layout unavailable"))?;
    // Cranelift 0.137's SP-to-FP offset includes spills, callee-save storage,
    // explicit stack slots, and the outgoing ABI argument area. With no machine
    // tail calls or stack arguments, 128 more bytes cover x86-64/Arm64 linkage,
    // incoming Win64 home space, alignment, and inline probe reach. Runtime
    // budgets the Rust helper's own frame(s) separately.
    const ABI_OVERHEAD: u32 = 128;
    let stack_bytes = layout
        .frame_to_fp_offset
        .checked_add(ABI_OVERHEAD)
        .ok_or_else(|| internal_error("Compact native stack bound overflow"))?;
    let code_bytes = code.code_info().total_size;
    // Cranelift JIT can redirect a distant call to a 16-byte veneer
    // following this body. Bound its reach before finalizing relocations.
    if !exported {
        let reach = if cfg!(target_arch = "aarch64") {
            1u64 << 27
        } else {
            1u64 << 31
        };
        let reserved = (code.buffer.relocs().len() as u64) * 16;
        if reserved != 0 && u64::from(code_bytes) + reserved >= reach {
            return Err(internal_error("Compact call veneer out of range"));
        }
    }
    Ok(ObjectBody {
        stack_bytes,
        code_bytes,
    })
}
