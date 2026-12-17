//! Internal machine entries use the platform register convention with
//! two word results. Rust only calls the ordinary C entry adapter.
use super::{banks, check_cancel, origins::Output};
use crate::internal_error;
use cranelift_codegen::{
    Context, RelocTarget,
    ir::{
        self, AbiParam, InstBuilder, MemFlagsData, Signature,
        condcodes::IntCC,
        immediates::{Ieee32, Ieee64},
        types,
    },
    settings::Flags,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::FrameExposure, diagnostic::BackendCompileError, object::ObjectBody};
use kagari_exec::{
    abi::{
        native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
        representation::ValueType,
    },
    heap,
    jit::{
        JitBanks, JitBody, JitSlot, JitVmCtx, LeafExport, ScalarTerminator,
        origins::{Part, Transition},
    },
};
use std::{collections::BTreeMap, iter, mem::offset_of};

/// An unframed closure reads its capture prefixes through two borrowed
/// pointers. Only the explicit arguments affect the indirect signature.
#[derive(Clone, Copy, Default)]
pub(super) struct Environment {
    pub(super) refs: usize,
    pub(super) scalars: usize,
}

/// A private call may supply field words to a predicate or carry its
/// successful guard into a framed consumer. Public entries stay material.
#[derive(Default)]
pub(super) enum Entry {
    #[default]
    Ordinary,
    Closure(Environment),
    Fields(BTreeMap<usize, usize>),
    Guarded {
        successor: usize,
        test: u32,
        on_true: bool,
    },
}

/// A private declaration in one JIT module. The platform ABI assigns
/// typed arguments to registers and the caller's outgoing area.
#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) id: FuncId,
    exposure: FrameExposure,
    pub(super) environment: Option<Environment>,
    pub(super) literals: Option<u32>,
}

impl Target {
    pub(super) fn framed(self) -> bool {
        self.exposure == FrameExposure::DuringCall
    }
}

pub(super) fn inputs(
    body: &JitBody,
    ctx: ir::Value,
    credit: Option<ir::Value>,
    environment: Option<Environment>,
) -> Vec<ir::Value> {
    let implicit = environment.map_or(0, |env| env.scalars + env.refs);
    let mut values = Vec::with_capacity(
        1 + body.param_count
            + 2 * usize::from(environment.is_some())
            + usize::from(body.group_result.is_some())
            + if credit.is_none() { body.ref_count } else { 3 }
            - implicit,
    );
    values.push(ctx);
    values.extend(credit);
    values
}

fn adapt_signature(
    sig: &mut Signature,
    entry: &Entry,
    child: &JitBody,
    exposure: FrameExposure,
) -> Result<(), BackendCompileError> {
    if matches!(entry, Entry::Fields(_) | Entry::Guarded { .. })
        && (child.param_count != 0
            || child.scalar_receiver
            || child.group_result.is_some()
            || matches!(child.export_leaf, Some(LeafExport::Closure { .. })))
    {
        return Err(internal_error("incompatible private entry parameters"));
    }
    match entry {
        Entry::Ordinary | Entry::Closure(_) => {}
        Entry::Fields(groups) => {
            for (&root, &words) in groups {
                // An exported leaf must keep the signature used by indirect calls.
                if exposure != FrameExposure::Never
                    || child.export_leaf.is_some()
                    || root >= child.ref_count
                    || words == 0
                    || words - 1 > (i32::MAX - heap::HEADER) as usize / size_of::<u64>()
                {
                    return Err(internal_error("invalid private field parameters"));
                }
                sig.params
                    .extend(iter::repeat_n(AbiParam::new(types::I64), words - 1));
            }
        }
        Entry::Guarded { .. } => {
            if exposure != FrameExposure::DuringCall {
                return Err(internal_error("guarded entry requires a frame"));
            }
            sig.params.push(AbiParam::new(types::I8));
        }
    }
    Ok(())
}

pub(super) enum Supply<'a> {
    Material(Option<ir::Value>),
    Fields(usize, &'a [ir::Value]),
}

/// Adapt material arguments at the call, after all argument evaluation.
/// The first field occupies the replaced root's position, preserving
/// every other root index. Extra fields follow the ordinary parameters.
pub(super) fn adapt_inputs(
    b: &mut FunctionBuilder,
    entry: &Entry,
    inputs: &mut Vec<ir::Value>,
    supply: Supply,
) {
    match entry {
        Entry::Ordinary | Entry::Closure(_) => {}
        Entry::Fields(groups) => {
            for (&root, &words) in groups {
                if let Supply::Fields(index, fields) = supply
                    && root == index
                {
                    assert_eq!(fields.len(), words);
                    inputs.extend_from_slice(&fields[1..]);
                    continue;
                }
                let owner = inputs[1 + root];
                let mut loaded = (0..words).map(|index| {
                    let offset = heap::HEADER + (index * size_of::<u64>()) as i32;
                    b.ins()
                        .load(types::I64, MemFlagsData::trusted(), owner, offset)
                });
                inputs[1 + root] = loaded.next().expect("nonempty predicate fields");
                inputs.extend(loaded);
            }
        }
        Entry::Guarded { .. } => {
            inputs.push(match supply {
                Supply::Material(Some(passed)) => passed,
                _ => b.ins().iconst(types::I8, 0),
            });
        }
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
    framed: bool,
    closure: bool,
    refs: usize,
) -> Signature {
    let mut sig = module.make_signature();
    sig.params
        .push(AbiParam::new(module.target_config().pointer_type()));
    if framed {
        // Remaining credit, this frame's root base, unpublished depth.
        sig.params.extend([AbiParam::new(types::I64); 3]);
    } else {
        if closure {
            sig.params
                .extend([AbiParam::new(module.target_config().pointer_type()); 2]);
        }
        sig.params
            .extend(iter::repeat_n(AbiParam::new(types::I64), refs));
    }
    sig.returns.extend([AbiParam::new(types::I64); 2]);
    sig
}

pub(super) fn declare_core(
    module: &mut impl Module,
    child: &JitBody,
    literals: Option<u32>,
    exposure: FrameExposure,
    entry: &Entry,
    cancel: &CancellationToken,
) -> Result<Target, BackendCompileError> {
    let environment = match child.export_leaf {
        Some(LeafExport::Closure {
            refs,
            scalars,
            signature,
            ..
        }) if exposure == FrameExposure::Never => {
            let env = Environment {
                refs: usize::from(refs),
                scalars: usize::from(scalars),
            };
            if signature == 0 {
                return Err(internal_error("invalid closure leaf environment"));
            }
            Some(env)
        }
        _ => match entry {
            Entry::Closure(env) => Some(*env),
            _ => None,
        },
    };
    if let Some(env) = environment
        && (exposure != FrameExposure::Never
            || child.scalar_receiver
            || env.refs > child.ref_count
            || env.scalars > child.param_count)
    {
        return Err(internal_error("invalid closure capture prefix"));
    }
    let captures = environment.unwrap_or_default();
    let params = child
        .slots
        .get(captures.scalars..child.param_count)
        .ok_or_else(|| internal_error("Compact JIT parameters exceed slot count"))?;
    let mut sig = core_signature(
        module,
        exposure == FrameExposure::DuringCall,
        environment.is_some(),
        child.ref_count - captures.refs,
    );
    let params = if child.scalar_receiver && exposure == FrameExposure::Never {
        sig.params.push(AbiParam::new(types::I64));
        params
            .get(1..)
            .ok_or_else(|| internal_error("missing scalar receiver"))?
    } else {
        params
    };
    for &ty in params {
        check_cancel(cancel)?;
        sig.params.push(AbiParam::new(scalar_type(ty)?));
    }
    // Keep the two native results for bits or trap origin and control.
    // Only a scalar group result needs a disjoint caller result area.
    if child.group_result.is_some() {
        sig.params
            .push(AbiParam::new(module.target_config().pointer_type()));
    }
    adapt_signature(&mut sig, entry, child, exposure)?;
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| internal_error(e.to_string()))?;
    Ok(Target {
        id,
        exposure,
        environment,
        literals,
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

/// Rust callbacks use the target C ABI even inside a private core.
/// Keep parameter types explicit for verification at each indirect call.
pub(super) fn import_callback<const N: usize>(
    module: &dyn Module,
    builder: &mut FunctionBuilder<'_>,
    params: [ir::Type; N],
    result: ir::Type,
) -> ir::SigRef {
    let mut sig = module.make_signature();
    sig.params.extend(params.map(AbiParam::new));
    sig.returns.push(AbiParam::new(result));
    builder.import_signature(sig)
}

pub(super) fn credit(builder: &mut FunctionBuilder, ctx: ir::Value) -> ir::Value {
    builder.ins().load(
        types::I64,
        MemFlagsData::trusted(),
        ctx,
        offset_of!(JitVmCtx, capacity) as i32,
    )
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

/// Zero returns directly to a private caller. Bias every published
/// PC (including word zero) and failure control by one. A verified
/// PC fits the low word and failures have zero low bits before bias.
pub(super) fn framed_control(b: &mut FunctionBuilder, control: ir::Value) -> ir::Value {
    b.ins().iadd_imm_s(control, 1)
}

/// Only adapters and the nonzero edge of a private return decode this.
pub(super) fn runtime_control(b: &mut FunctionBuilder, code: ir::Value) -> ir::Value {
    b.ins().iadd_imm_s(code, -1)
}

/// An unframed core can fail only with a negative native trap status.
/// Success carries the verified PC below and the u16 source home of
/// a returned reference above. A framed child can also fail with a
/// positive Runtime status and never encodes a home.
pub(super) fn leaf_failed(b: &mut FunctionBuilder, code: ir::Value) -> ir::Value {
    b.ins().icmp_imm_s(IntCC::SignedLessThan, code, 0)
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

pub(super) fn adapter(
    module: &mut impl Module,
    body: &JitBody,
    core: Target,
    adaptation: &Entry,
    inner: ObjectBody,
    output: &mut Output<'_>,
    cancel: &CancellationToken,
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
    let available = core.framed().then(|| credit(&mut b, ctx));
    let mut inputs = inputs(body, ctx, available, core.environment);
    if core.framed() {
        // A scalar entry need not even have a Runtime bank. Only an
        // admitted machine edge can require one in that case.
        let zero = b.ins().iconst(types::I64, 0);
        let roots = if body.banked() {
            root_bank(&mut b, ctx)
        } else {
            zero
        };
        inputs.extend([roots, zero]);
    }
    let receiver = !core.framed() && body.scalar_receiver;
    if receiver {
        inputs.push(parameter_word(
            &mut b,
            args,
            0,
            body.slots[0],
            MemFlagsData::trusted(),
        )?);
    }
    let captures = core.environment.unwrap_or_default();
    if !core.framed() && (body.ref_count != 0 || core.environment.is_some()) {
        let roots = if body.ref_count == 0 {
            b.ins().iconst(module.target_config().pointer_type(), 0)
        } else {
            root_bank(&mut b, ctx)
        };
        if core.environment.is_some() {
            inputs.extend([roots, args]);
        }
        for index in captures.refs..body.ref_count {
            check_cancel(cancel)?;
            inputs.push(banks::bank_word(&mut b, roots, index as u32)?);
        }
    }
    for (index, &ty) in body.slots[..body.param_count]
        .iter()
        .enumerate()
        .skip(usize::from(receiver) + captures.scalars)
    {
        check_cancel(cancel)?;
        inputs.push(load_parameter(
            &mut b,
            args,
            index,
            ty,
            MemFlagsData::trusted(),
        )?);
    }
    if body.group_result.is_some() {
        inputs.push(out);
    }
    adapt_inputs(&mut b, adaptation, &mut inputs, Supply::Material(None));
    let call = b.ins().call(function, &inputs);
    if let Some(maps) = output.maps() {
        maps.tag(b.func, call, Transition::Adapter);
    }
    let [bits, code] = *b
        .inst_results(call)
        .first_chunk::<2>()
        .expect("machine result");
    let error = b.create_block();
    let ok = b.create_block();
    b.set_cold_block(error);
    let code = if core.framed() {
        runtime_control(&mut b, code)
    } else {
        code
    };
    let high = high_word(&mut b, code);
    let failure = if core.framed() {
        high
    } else {
        leaf_failed(&mut b, code)
    };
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
    let mut pc = code;
    if matches!(result, Some(JitSlot::Scalar(_))) {
        b.ins().store(MemFlagsData::trusted(), bits, out, 0);
    } else if !core.framed()
        && matches!(result, Some(JitSlot::Root(_) | JitSlot::Group(_, Some(_))))
    {
        let base = root_bank(&mut b, ctx);
        let home = b.ins().uextend(types::I64, high);
        let offset = b.ins().ishl_imm_u(home, 3);
        let address = b.ins().iadd(base, offset);
        b.ins().store(MemFlagsData::trusted(), bits, address, 0);
        pc = b.ins().band_imm_u(code, i64::from(u32::MAX));
    }
    // Runtime can observe the caller again. A successful core may have
    // borrowed this entire suffix for a chain of private children.
    // Use the renewed root base, never the one preceding the call.
    if !EXECUTION_CANCELLATION && body.outgoing_refs != 0 {
        let pointer = module.target_config().pointer_type();
        let roots = root_bank(&mut b, ctx);
        banks::clear_words(&mut b, roots, banks::root_window(body, pointer)?)?;
    }
    publish(&mut b, ctx, pc, out, body);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    let wrapper = emit(module, context, id, output, Part::Adapter)?;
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
    output: &mut Output<'_>,
    part: Part,
) -> Result<ObjectBody, BackendCompileError> {
    module
        .define_function(id, &mut context)
        .map_err(|e| internal_error(format!("define Compact native body: {e}")))?;
    let code = context
        .compiled_code()
        .ok_or_else(|| internal_error("compiled Compact native code unavailable"))?;
    output.record(id, code, part)?;
    let exported = output.symbol().is_some();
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
    let stack_bytes = stack_bound(layout.frame_to_fp_offset, module.isa().flags())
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

// Cranelift 0.137 charges spills, callee saves, slots and outgoing arguments
// (including Win64 home space) to this frame. The caller owns incoming
// arguments. No machine tail calls grow that area. Both supported targets
// use at most two linkage words, including the x64 return address.
fn stack_bound(frame_to_fp: u32, flags: &Flags) -> Option<u32> {
    const LINKAGE: u32 = 16;
    let bytes = frame_to_fp.checked_add(LINKAGE)?;
    if flags.enable_probestack() {
        // Probes start after linkage. Cranelift includes a possible callee's
        // linkage in the probed size, then loop probes touch whole guards.
        let guard = 1u32.checked_shl(flags.probestack_size_log2().into())?;
        if bytes >= guard {
            return bytes.checked_next_multiple_of(guard)?.checked_add(LINKAGE);
        }
    }
    Some(bytes)
}
