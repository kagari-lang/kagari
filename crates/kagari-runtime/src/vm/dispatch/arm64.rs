//! Non-collecting AArch64 projection of a run of verified instructions.
//!
//! The ordinary loop owns the frame, effects, faults, polls and observers.
//! Each handler either commits a full operation or leaves the current record
//! for the Rust arm to execute. On integer overflow it leaves both destination
//! and PC untouched. Rust commits a wrapped result or reports the original
//! fault according to the linked body's policy. No call, stack
//! adjustment, heap allocation, point of reentry or pointer retained on exit.

#[cfg(test)]
mod tests;

use std::{arch::naked_asm, ffi::c_void, mem, slice};

use kagari_bytecode::word::{
    Opcode,
    read::{Dispatch, PreparedInstruction},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    heap::{self, ArrayKind},
};

use crate::{
    code::{
        PreparedFunc,
        aggregate::{DIRECT_PAYLOAD, NESTED_PAYLOAD},
        numeric::keys,
    },
    heap::{GcHeap, storage::arm64 as layout},
    vm::scratch::Registers,
};

/// Run from a nonempty suffix to the first instruction requiring Rust.
///
/// # Safety
/// The active frame must own these initialized windows for this exact
/// body and the suffix must end at its final record. Every managed word
/// is live in the borrowed heap or an immutable lease. Single stepping
/// must be inactive. If Host proxies may exist, `needs_host_checks` must
/// be true so every retaining store returns to Rust before committing.
/// With cancellation enabled, Rust also owns all backward transfers.
#[inline]
pub(super) unsafe fn advance<'a>(
    body: &'a PreparedFunc,
    suffix: &'a [PreparedInstruction],
    registers: &mut Registers<'_>,
    _heap: &mut GcHeap,
    needs_host_checks: bool,
) -> &'a [PreparedInstruction] {
    let (first, constants, storage) = body.segment_bases();
    // SAFETY: instruction verification proves the lanes (including staged
    // destinations), fallthroughs and constant indices. The linker has
    // converted targets to ordinals in this same immutable record array.
    // No observer, growth or collection can invalidate these bases.
    let stopped = unsafe {
        run(
            first.cast(),
            suffix.as_ptr().cast(),
            registers.scalars.as_mut_ptr(),
            registers.refs.as_mut_ptr().cast(),
            constants,
            u32::from(needs_host_checks),
            storage,
        )
    }
    .cast::<PreparedInstruction>();
    // SAFETY: the only PC assignments are one verified fallthrough and
    // first + 12 * a linked target. A backward edge can precede the input
    // suffix. Both addresses belong to the full array leased by body.
    let end = suffix.as_ptr_range().end;
    unsafe { slice::from_raw_parts(stopped, end.offset_from_unsigned(stopped)) }
}

// Derive each actual key, including the linked specializations. No wire
// discriminant or compiler-specific niche value is hardcoded in assembly.
const fn key(action: Dispatch) -> u8 {
    // SAFETY: Dispatch occupies one byte, fully used to distinguish its
    // variants and all Word values. Every bit pattern is valid for u8.
    unsafe { mem::transmute(action) }
}

// One declaration supplies the assembler table and its key operands.
// A spelling change or reassignment of a Rust opcode cannot silently
// select a different operation by its old numerical value.
macro_rules! segment {
    ($($word:ident => $handler:ident,)+ ; $($key:ident => $special:ident,)+) => {
        naked_asm!(
            include_str!("arm64/segment.s"),
            $(concat!("kg_entry {", stringify!($word), "}, Lkg_", stringify!($handler)),)+
            $(concat!("kg_entry {", stringify!($key), "}, Lkg_", stringify!($special)),)+
            "kg_entry 255, Lkg_stop",
            ".purgem kg_entry",
            add_u64 = const keys::ADD_U64,
            gt_f64 = const keys::GT_F64,
            lt_u64 = const keys::LT_U64,
            eq_u64 = const keys::EQ_U64,
            eq_f64 = const keys::EQ_F64,
            lt_f64 = const keys::LT_F64,
            le_f64 = const keys::LE_F64,
            i32_u64 = const keys::I32_U64,
            u32_u64 = const keys::U32_U64,
            u8_u64 = const keys::U8_U64,
            u64_u8 = const keys::U64_U8,
            array = const layout::ARRAY,
            fields = const layout::FIELDS,
            structure = const heap::STRUCT,
            readonly = const layout::READONLY,
            tag_shift = const layout::TAG_SHIFT,
            inline_tag = const heap::INLINE,
            inline_payload = const (heap::INLINE | heap::HAS_PAYLOAD),
            payload_shift = const heap::PAYLOAD_SHIFT,
            direct_payload = const DIRECT_PAYLOAD,
            nested_payload = const NESTED_PAYLOAD,
            ref_kind = const ArrayKind::Ref as u16,
            wide_kind = const ArrayKind::Wide as u16,
            byte_kind = const ArrayKind::U8 as u16,
            half_kind = const ArrayKind::U16 as u16,
            word_kind = const ArrayKind::U32 as u16,
            bool_kind = const ArrayKind::Bool as u16,
            i32_kind = const ArrayKind::I32 as u16,
            cancellation = const EXECUTION_CANCELLATION as u8,
            $($word = const key(Dispatch::Word(Opcode::$word)),)+
            $($key = const key(Dispatch::$key),)+
        )
    };
}

// SAFETY: the leaf follows AAPCS64, uses only volatile registers x0..x17
// and d0..d1 and returns via the untouched link register. Every table
// entry is a code offset fixed at assembly time. No program data can
// supply an indirect target or replace the table.
#[unsafe(naked)]
unsafe extern "C" fn run(
    first: *const u8,
    current: *const u8,
    scalars: *mut u64,
    refs: *mut c_void,
    constants: *const u8,
    needs_host_checks: u32,
    storage: *const u8,
) -> *const u8 {
    segment! {
        LoadImmI => immediate,
        LoadConst => constant,
        LoadConstWide => constant,
        MoveRef => ref,
        MoveScalar => scalar,
        MoveToOutRef => ref,
        MoveToOutScalar => scalar,
        AddI32 => add,
        SubI32 => sub,
        MulI32 => mul,
        EqI32 => eq,
        LtI32 => lt,
        Jump => jump,
        JumpBack => back,
        JumpIfTrue => true,
        JumpIfFalse => false,
        JumpLong => jump,
        JumpBackLong => back,
        JumpIfTrueLong => true,
        JumpIfFalseLong => false,
        JumpIfLtI32 => branch_lt,
        JumpIfLtI32Imm => branch_lt_imm,
        ForLoopI32 => latch,
        AddI32Imm => add_imm,
        SubI32Imm => sub_imm,
        MulI32Imm => mul_imm,
        GetStructFieldScalar => scalar_field,
        GetStructFieldRef => ref_field,
        GetEnumPayloadScalar => enum_scalar,
        GetEnumPayloadRef => enum_ref,
        TestEnumVariant => test,
        ArrayGetScalar => array_scalar,
        ArrayGetRef => array_ref,
        ArraySetScalar => array_set_scalar,
        ArraySetRef => array_set_ref,
        SetStructFieldScalar => set_scalar,
        SetStructFieldRef => set_ref,
        NumericConvert => cast,
        NumericBinary => binary,
        RemI32Imm => rem_imm,
        NumericBinaryImm => binary_imm,
        JumpIfEqI32 => branch_eq,
        ;
        AddF64 => fadd,
        MulF64 => fmul,
        SubF64 => fsub,
        DivF64 => fdiv,
        EnumTagOnly => make_tag,
        EnumScalar => make_scalar,
        EnumRef => make_ref,
        GroupMake => group_make,
        GroupCopy => group_copy,
        GroupArrayGet => array_wide_get,
        GroupArraySet => array_wide_set,
        GroupTag => group_tag,
        GroupPayload => group_payload,
        MixedMake => mixed_make,
        MixedTuple => mixed_tuple,
        MixedCopy => mixed_copy,
        GroupRoot => group_root,
    }
}
