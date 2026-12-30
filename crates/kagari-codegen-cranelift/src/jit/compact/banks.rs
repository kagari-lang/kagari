//! Address checked root and scalar banks from either side of a machine call.
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC};
use cranelift_frontend::FunctionBuilder;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::JitBody;
use std::ops::Range;

pub(super) fn offset(slot: u32, width: u32) -> Result<i32, BackendCompileError> {
    slot.checked_mul(width)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| internal_error("Compact bank offset exceeds CLIF range"))
}

// Check the entire physical window before narrowing any slot, even
// when only a few locals have SSA definitions.
pub(super) fn root_window(
    body: &JitBody,
    pointer: ir::Type,
) -> Result<Range<u32>, BackendCompileError> {
    let end = body
        .refs
        .len()
        .checked_add(body.outgoing_refs)
        .and_then(|end| u32::try_from(end).ok())
        .ok_or_else(|| internal_error("invalid Compact JIT root window"))?;
    if let Some(last) = end.checked_sub(1) {
        offset(last, pointer.bytes())?;
    }
    Ok(body.refs.len() as u32..end)
}

// Physical banks only. Region arguments use the current private mirror.
pub(super) fn bank_word(
    builder: &mut FunctionBuilder<'_>,
    bank: ir::Value,
    src: u32,
) -> Result<ir::Value, BackendCompileError> {
    let word = builder.func.dfg.value_type(bank);
    Ok(builder.ins().load(
        word,
        MemFlagsData::trusted(),
        bank,
        offset(src, word.bytes())?,
    ))
}

// This bound controls only emitted instructions. Even the long path
// stays in native code with no callback, allocation or safepoint.
pub(super) fn needs_clear_loop(words: Range<u32>) -> bool {
    words.len() > 16
}

pub(super) fn clear_words(
    builder: &mut FunctionBuilder<'_>,
    base: ir::Value,
    words: Range<u32>,
) -> Result<(), BackendCompileError> {
    if words.is_empty() {
        return Ok(());
    }
    let pointer = builder.func.dfg.value_type(base);
    let null = builder.ins().iconst(pointer, 0);
    if !needs_clear_loop(words.clone()) {
        for slot in words {
            builder.ins().store(
                MemFlagsData::trusted(),
                null,
                base,
                offset(slot, pointer.bytes())?,
            );
        }
        return Ok(());
    }
    // root_window checked every physical displacement. A child
    // extent is also bounded by the admitted capacity lanes.
    let bytes = i64::from(pointer.bytes());
    let start = builder
        .ins()
        .iadd_imm_u(base, i64::from(words.start) * bytes);
    let end = builder.ins().iadd_imm_u(base, i64::from(words.end) * bytes);
    let clear = builder.create_block();
    let done = builder.create_block();
    if builder
        .current_block()
        .is_some_and(|block| builder.func.layout.is_cold(block))
    {
        builder.set_cold_block(clear);
        builder.set_cold_block(done);
    }
    builder.append_block_param(clear, pointer);
    builder.ins().jump(clear, &[start.into()]);
    builder.switch_to_block(clear);
    let ptr = builder.block_params(clear)[0];
    builder.ins().store(MemFlagsData::trusted(), null, ptr, 0);
    let next = builder.ins().iadd_imm_u(ptr, bytes);
    let more = builder.ins().icmp(IntCC::NotEqual, next, end);
    builder.ins().brif(more, clear, &[next.into()], done, &[]);
    builder.switch_to_block(done);
    Ok(())
}
