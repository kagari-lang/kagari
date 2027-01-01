//! Internal machine entries use Cranelift Fast with
//! two word results. Rust only calls the ordinary C entry adapter.
use super::{Link, banks, check_cancel, origins::Output, stack::Reach};
use crate::internal_error;
use cranelift_codegen::{
    CompiledCode, Context, RelocTarget,
    ir::{
        self, AbiParam, InstBuilder, MemFlagsData, Signature,
        immediates::{Ieee32, Ieee64},
        types,
    },
    isa::CallConv,
    settings::{Flags, ProbestackStrategy},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        FrameExposure,
        physical::call::{self, Handoff, Input},
    },
    diagnostic::BackendCompileError,
};
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::{
    abi::{native_call::JIT_STATUS_OK, representation::ValueType},
    jit::{
        JitBanks, JitBody, JitSlot, JitVmCtx, ScalarTerminator,
        origins::{Part, Transition},
    },
};
use std::mem::offset_of;

/// The target-specific symbol for one shared handoff.
#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) id: FuncId,
    pub(super) handoff: Handoff,
}

impl Target {
    /// Exposure still restricts leaf exports and retained substitutions, not the ABI.
    pub(super) fn framed(self) -> bool {
        self.handoff.frame == FrameExposure::DuringCall
    }
}

pub(super) fn scalar_type(ty: ValueType) -> Result<ir::Type, BackendCompileError> {
    // Narrow numeric domains keep their Compact slot types; numeric lowering
    // checks and computes at the operation's semantic width.
    match ty {
        ValueType::Unit | ValueType::Bool => Ok(types::I8),
        ValueType::I32 | ValueType::Char => Ok(types::I32),
        ValueType::I64 | ValueType::U64 => Ok(types::I64),
        ValueType::F32 => Ok(types::F32),
        ValueType::F64 => Ok(types::F64),
        _ => Err(BackendCompileError::unsupported(format!(
            "unsupported Compact JIT slot: {ty:?}"
        ))),
    }
}

// Constants have no intermediate bank word. Emit their actual width
// before range analysis and branch simplification inspect the graph.
pub(super) fn scalar_constant(
    builder: &mut FunctionBuilder<'_>,
    ty: ValueType,
    bits: u64,
) -> Result<ir::Value, BackendCompileError> {
    Ok(match scalar_type(ty)? {
        types::F32 => builder.ins().f32const(Ieee32::with_bits(bits as u32)),
        types::F64 => builder.ins().f64const(Ieee64::with_bits(bits)),
        int => builder
            .ins()
            .iconst(int, (bits & (u64::MAX >> (64 - int.bits()))) as i64),
    })
}

pub(super) fn unpack_scalar(
    builder: &mut FunctionBuilder<'_>,
    ty: ValueType,
    bits: ir::Value,
) -> Result<ir::Value, BackendCompileError> {
    Ok(match scalar_type(ty)? {
        types::I64 => bits,
        types::F32 => {
            let bits = builder.ins().ireduce(types::I32, bits);
            builder.ins().bitcast(types::F32, MemFlagsData::new(), bits)
        }
        types::F64 => builder.ins().bitcast(types::F64, MemFlagsData::new(), bits),
        ty => builder.ins().ireduce(ty, bits),
    })
}

pub(super) fn load_parameter(
    builder: &mut FunctionBuilder<'_>,
    args: ir::Value,
    index: usize,
    ty: ValueType,
    flags: MemFlagsData,
) -> Result<ir::Value, BackendCompileError> {
    let bits = parameter_word(builder, args, index, ty, flags)?;
    unpack_scalar(builder, ty, bits)
}

fn parameter_word(
    builder: &mut FunctionBuilder<'_>,
    args: ir::Value,
    index: usize,
    ty: ValueType,
    flags: MemFlagsData,
) -> Result<ir::Value, BackendCompileError> {
    if ty == ValueType::Unit {
        return Ok(builder.ins().iconst(types::I64, 0));
    }
    let slot = u32::try_from(index).map_err(|_| internal_error("invalid scalar argument index"))?;
    let offset = banks::offset(slot, types::I64.bytes())?;
    Ok(builder.ins().load(types::I64, flags, args, offset))
}

pub(super) fn core_signature(
    module: &dyn Module,
    handoff: Handoff,
    mut scalar: impl FnMut(usize) -> Result<ValueType, BackendCompileError>,
    cancel: &CancellationToken,
) -> Result<Signature, BackendCompileError> {
    let mut signature = Signature::new(CallConv::Fast);
    let pointer = module.target_config().pointer_type();
    for input in handoff.inputs() {
        check_cancel(cancel)?;
        let ty = match input {
            Input::Scalar(id) => scalar_type(scalar(id)?)?,
            Input::Root(_) | Input::Receiver => types::I64,
            Input::Context | Input::CaptureRoots | Input::CaptureScalars | Input::Reply => pointer,
        };
        signature.params.push(AbiParam::new(ty));
    }
    signature.returns.extend([AbiParam::new(types::I64); 2]);
    Ok(signature)
}

pub(super) fn declare_core(
    module: &mut impl Module,
    child: &JitBody,
    handoff: Handoff,
    collecting: bool,
    cancel: &CancellationToken,
) -> Result<Target, BackendCompileError> {
    // Imported leaves have no per-binding effect field. Their callers
    // rely on this exclusion when recording an empty suspended root set.
    if handoff.frame == FrameExposure::Never && collecting {
        return Err(internal_error(
            "collecting target classified as a private leaf",
        ));
    }
    let sig = core_signature(module, handoff, |id| Ok(child.slots[id]), cancel)?;
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| internal_error(e.to_string()))?;
    Ok(Target { id, handoff })
}

pub(super) fn signature(module: &impl Module) -> Signature {
    let mut signature = module.make_signature();
    signature
        .params
        .extend([AbiParam::new(module.target_config().pointer_type()); 3]);
    signature.returns.push(AbiParam::new(types::I32));
    signature
}

/// Rust callbacks use the target C ABI even inside a private core.
/// Keep parameter types explicit for verification at each indirect call.
pub(super) fn import_callback(
    module: &dyn Module,
    builder: &mut FunctionBuilder<'_>,
    params: impl IntoIterator<Item = ir::Type>,
    result: impl Into<Option<ir::Type>>,
) -> ir::SigRef {
    let mut sig = module.make_signature();
    sig.params.extend(params.into_iter().map(|ty| {
        let arg = AbiParam::new(ty);
        // The only narrow callback argument is the unsigned ArrayKind tag.
        if ty == types::I16 { arg.uext() } else { arg }
    }));
    sig.returns.extend(result.into().map(AbiParam::new));
    builder.import_signature(sig)
}

/// Only public C entries have the extra word for the completed shape.
/// All group stores precede this marker and the final PC publication.
pub(super) fn publish(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    pc: ir::Value,
    out: ir::Value,
    body: &JitBody,
) {
    if let Some(group) = body.group_result {
        let marker = b.ins().iconst(types::I64, group.marker() as i64);
        b.ins().store(
            MemFlagsData::trusted(),
            marker,
            out,
            (group.words.width() * size_of::<u64>()) as i32,
        );
    }
    b.ins().store(
        MemFlagsData::trusted(),
        pc,
        ctx,
        offset_of!(JitVmCtx, return_pc) as i32,
    );
    let ok = b.ins().iconst(types::I32, i64::from(JIT_STATUS_OK));
    b.ins().return_(&[ok]);
}

/// Restore the original return word before it crosses the C boundary.
/// A failure carries its status in the high half and ignores the word.
pub(super) fn runtime_control(b: &mut FunctionBuilder, code: ir::Value) -> ir::Value {
    b.ins().iadd_imm_s(code, -(call::PC_BIAS as i64))
}

/// Check the common terminal failure bit before reading a payload.
pub(super) fn failed(b: &mut FunctionBuilder, code: ir::Value) -> ir::Value {
    b.ins().band_imm_u(code, call::FAILURE as i64)
}

pub(super) fn high_word(b: &mut FunctionBuilder, code: ir::Value) -> ir::Value {
    let high = b.ins().ushr_imm_u(code, 32);
    b.ins().ireduce(types::I32, high)
}

fn root_bank(b: &mut FunctionBuilder, ctx: ir::Value) -> ir::Value {
    let pointer = b.func.dfg.value_type(ctx);
    let flags = MemFlagsData::trusted();
    let runtime = b
        .ins()
        .load(pointer, flags, ctx, offset_of!(JitVmCtx, runtime) as i32);
    b.ins()
        .load(pointer, flags, runtime, offset_of!(JitBanks, roots) as i32)
}

pub(super) fn record_entry(b: &mut FunctionBuilder, ctx: ir::Value) {
    let pointer = b.func.dfg.value_type(ctx);
    let flags = MemFlagsData::trusted();
    let fp = b.ins().get_frame_pointer(pointer);
    let stop = b.ins().get_return_address(pointer);
    b.ins()
        .store(flags, fp, ctx, offset_of!(JitVmCtx, entry_fp) as i32);
    b.ins()
        .store(flags, stop, ctx, offset_of!(JitVmCtx, stop_pc) as i32);
}

pub(super) fn adapter(
    module: &mut impl Link,
    body: &JitBody,
    core: Target,
    inner_bytes: u32,
    output: &mut Output<'_>,
    cancel: &CancellationToken,
    context: &mut Context,
) -> Result<(FuncId, u32), BackendCompileError> {
    #[cfg(feature = "jit-call-controls")]
    let _adapter = timing::span("adapter");
    module.clear_context(context);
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
    let flags = MemFlagsData::trusted();
    let pointer = module.target_config().pointer_type();
    if output.maps().is_some() {
        record_entry(&mut b, ctx);
    }
    // A scalar entry need not have a Runtime bank.
    let roots = if body.ref_count != 0 {
        root_bank(&mut b, ctx)
    } else {
        b.ins().iconst(pointer, 0)
    };
    let mut inputs = Vec::new();
    for input in core.handoff.inputs() {
        check_cancel(cancel)?;
        inputs.push(match input {
            Input::Context => ctx,
            Input::CaptureRoots => roots,
            Input::CaptureScalars => args,
            Input::Receiver => parameter_word(&mut b, args, 0, body.slots[0], flags)?,
            Input::Root(i) => banks::bank_word(&mut b, roots, i as u32)?,
            Input::Scalar(i) => load_parameter(&mut b, args, i, body.slots[i], flags)?,
            Input::Reply => out,
        });
    }
    let call = b.ins().call(function, &inputs);
    if let Some(maps) = output.maps() {
        maps.direct(b.func, call, Some(Transition::Adapter), core.id, false);
    }
    let [code, bits] = *b
        .inst_results(call)
        .first_chunk::<2>()
        .expect("machine result");
    let error = b.create_block();
    let ok = b.create_block();
    b.set_cold_block(error);
    let high = high_word(&mut b, code);
    let failure = failed(&mut b, code);
    b.ins().brif(failure, error, &[], ok, &[]);
    b.switch_to_block(error);
    b.ins().store(
        MemFlagsData::trusted(),
        bits,
        ctx,
        offset_of!(JitVmCtx, trap_origin) as i32,
    );
    b.ins().return_(&[high]);
    b.switch_to_block(ok);
    // All successful exits have the same result kind. Distinct reference
    // exits can name different physical slots even with identical types.
    let result = body.blocks.iter().find_map(|block| match block.terminator {
        ScalarTerminator::Return { value, .. } => Some(value),
        _ => None,
    });
    let mut pc = runtime_control(&mut b, code);
    if matches!(result, Some(JitSlot::Scalar(_))) {
        b.ins().store(MemFlagsData::trusted(), bits, out, 0);
    } else if matches!(result, Some(JitSlot::Root(_) | JitSlot::Group(_, Some(_)))) {
        let base = root_bank(&mut b, ctx);
        let home = b.ins().uextend(types::I64, high);
        let offset = b.ins().ishl_imm_u(home, 3);
        let address = b.ins().iadd(base, offset);
        b.ins().store(MemFlagsData::trusted(), bits, address, 0);
        pc = b.ins().band_imm_u(pc, i64::from(u32::MAX));
    }

    publish(&mut b, ctx, pc, out, body);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    let wrapper = emit(module, context, id, output, Part::Adapter)?;
    #[cfg(feature = "jit-call-controls")]
    timing::count("adapter_bytes", wrapper as usize);
    let code_bytes = inner_bytes
        .checked_add(wrapper)
        .ok_or_else(|| internal_error("adapter text bound overflow"))?;
    Ok((id, code_bytes))
}

pub(super) fn emit(
    module: &mut impl Link,
    context: &mut Context,
    id: FuncId,
    output: &mut Output<'_>,
    part: Part,
) -> Result<u32, BackendCompileError> {
    // With per-pass diagnostics enabled Cranelift verifies the input
    // on entry. Otherwise check it here, after any explicit e-graph pass.
    if !module.isa().flags().enable_verifier() {
        #[cfg(feature = "jit-call-controls")]
        let _verify = timing::nested("clif_verification");
        context
            .verify(module.isa())
            .map_err(|error| internal_error(format!("verify Compact native body: {error}")))?;
    }
    {
        // JITModule compiles and installs bytes together; include the equivalent
        // explicit compile + byte definition for loop-aligned functions.
        #[cfg(feature = "jit-call-controls")]
        let _machine = timing::nested("machine_compile");
        if let Some(maps) = output.maps()
            && maps.label.is_some()
        {
            module.define_loop(id, context, maps)
        } else {
            module.define_function(id, context).map_err(Box::new)
        }
        .map_err(|e| internal_error(format!("define Compact native body: {e:?}")))?;
    }
    let code = context
        .compiled_code()
        .ok_or_else(|| internal_error("compiled Compact native code unavailable"))?;
    let reach = bounds(code, module.isa().flags(), None)?;
    if let Some(maps) = output.maps() {
        maps.record(id, code, &context.func, part, reach)?;
    }
    Ok(code.code_info().total_size)
}

pub(super) fn bounds(
    code: &CompiledCode,
    flags: &Flags,
    exported: Option<&ir::Function>,
) -> Result<Reach, BackendCompileError> {
    // All AOT helper calls go through the context. Do not publish code needing
    // external symbols, including libcalls introduced by machine lowering.
    if let Some(function) = exported
        && let Some(reloc) = code
            .buffer
            .relocs()
            .iter()
            .find(|reloc| matches!(reloc.target, RelocTarget::ExternalName(_)))
    {
        let target = reloc.target.display(Some(&function.params));
        return Err(internal_error(format!(
            "unexpected Compact AOT relocation: {target}"
        )));
    }
    let layout = code
        .buffer
        .frame_layout()
        .ok_or_else(|| internal_error("compiled Compact native frame layout unavailable"))?;
    let frame = stack_bound(layout.frame_to_fp_offset, flags)
        .ok_or_else(|| internal_error("Compact native stack bound overflow"))?;
    let code_bytes = code.code_info().total_size;
    // Cranelift JIT can redirect a distant call to a 16-byte veneer
    // following this body. Bound its reach before finalizing relocations.
    if exported.is_none() {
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
    Ok(frame)
}

// Cranelift 0.139 charges spills, callee saves, slots and outgoing arguments
// (including Win64 home space) to this frame. The caller owns incoming
// arguments. No machine tail calls grow that area. Both supported targets
// use at most two linkage words, including the x64 return address.
fn stack_bound(frame_to_fp: u32, flags: &Flags) -> Option<Reach> {
    const LINKAGE: u32 = 16;
    let held = frame_to_fp
        .checked_next_multiple_of(16)?
        .checked_add(LINKAGE)?;
    let mut local = held;
    if flags.enable_probestack() {
        if flags.probestack_strategy() != ProbestackStrategy::Inline {
            return None;
        }
        // Probes start after linkage. Cranelift includes a possible callee's
        // linkage in the probed size, then loop probes touch whole guards.
        let guard = 1u32.checked_shl(flags.probestack_size_log2().into())?;
        if held >= guard {
            local = held.checked_next_multiple_of(guard)?.checked_add(LINKAGE)?;
        }
    }
    Some(Reach { held, local })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::settings::{self, Configurable};

    #[test]
    fn stack_bound_covers_alignment_linkage_and_transient_probes_without_wrapping() {
        let mut settings = settings::builder();
        settings.enable("enable_probestack").unwrap();
        settings.set("probestack_strategy", "inline").unwrap();
        settings.set("probestack_size_log2", "12").unwrap();
        let flags = Flags::new(settings);
        for (layout, held, local) in [
            (0, 16, 16),
            (1, 32, 32),
            (4096 - 16, 4096, 4096 + 16),
            (5 * 4096, 5 * 4096 + 16, 6 * 4096 + 16),
        ] {
            let frame = stack_bound(layout, &flags).unwrap();
            assert_eq!((frame.held, frame.local), (held, local));
        }
        for layout in [u32::MAX, u32::MAX - 15, u32::MAX - 4095] {
            assert!(stack_bound(layout, &flags).is_none());
        }
    }
}
