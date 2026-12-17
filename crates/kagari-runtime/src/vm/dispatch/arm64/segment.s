// Leaf AAPCS64. x0 first record, x1 current, x2 scalar bank, x3 ref bank,
// x4 constants, w5 Host storage checks, x6 storage sites, x7 table base,
// x8-x17 and d0-d1 temporary. Keep w5 intact through every handler.
// Keep x1 on the current record through the last fallible check.

.macro kg_fetch
    ldrb w8, [x1, #11]
    ldrsw x8, [x7, x8, lsl #2]
    add x8, x7, x8
    br x8
.endm

.macro kg_next
    add x1, x1, #12
    kg_fetch
.endm

.macro kg_ab
    ldrh w9, [x1, #4]
    ldrh w10, [x1, #6]
.endm

.macro kg_abc
    kg_ab
    ldrh w11, [x1, #8]
.endm

    adr x7, Lkg_table
    kg_fetch

Lkg_stop:
    mov x0, x1
    ret

Lkg_ref:
    kg_ab
    ldr x12, [x3, x10, lsl #3]
    str x12, [x3, x9, lsl #3]
    kg_next

// Widening preserves the canonical word, including the sign extension
// of a negative i32. Validate the source before committing. Narrowing
// from u64 preserves exactly the low eight bits.
Lkg_cast:
    ldr w12, [x1]
    kg_ab
    ldr x10, [x2, x10, lsl #3]
    cmp w12, #{i32_u64}
    b.ne 2f
    cmp x10, w10, sxtw
    b.ne Lkg_stop
    b 3f
2:  cmp w12, #{u32_u64}
    b.ne 4f
    cmp x10, w10, uxtw
    b.ne Lkg_stop
    b 3f
4:  cmp w12, #{u8_u64}
    b.ne 5f
    cmp x10, w10, uxtb
    b.ne Lkg_stop
    b 3f
5:  cmp w12, #{u64_u8}
    b.ne Lkg_stop
    and x10, x10, #255
3:  str x10, [x2, x9, lsl #3]
    kg_next

Lkg_scalar:
    kg_ab
    ldr x12, [x2, x10, lsl #3]
    str x12, [x2, x9, lsl #3]
    kg_next

// Only admitted constructors with no staged roots reach this segment.
// Bit 2 selects a triple. The low two bits count trailing active
// words. Snapshot B before any store, and never read B for zero words.
Lkg_group_make:
    kg_abc
    ldr w12, [x1]
    add x9, x2, x9, lsl #3
    tbnz w12, #2, 2f
    cbz w12, 1f
    ldr x12, [x2, x10, lsl #3]
1:  stp x11, x12, [x9]
    kg_next
2:  tbz w12, #1, 3f
    add x10, x2, x10, lsl #3
    ldp x12, x13, [x10]
    str x11, [x9]
    stp x12, x13, [x9, #8]
    kg_next
3:  mov x13, xzr
    tbz w12, #0, 4f
    ldr x13, [x2, x10, lsl #3]
4:  stp x11, xzr, [x9]
    str x13, [x9, #16]
    kg_next

// Source and destination may overlap. Load all words before the first store.
Lkg_group_copy:
    kg_abc
    add x10, x2, x10, lsl #3
    add x9, x2, x9, lsl #3
    ldp x12, x13, [x10]
    tbz w11, #0, 1f
    ldr x14, [x10, #16]
    str x14, [x9, #16]
1:  stp x12, x13, [x9]
    kg_next

Lkg_group_tag:
    kg_abc
    ldr w12, [x1]
    ldr x13, [x2, x9, lsl #3]
    cbz w12, 1f
    cmp x13, x11
    cset x13, eq
1:  str x13, [x2, x10, lsl #3]
    kg_next

Lkg_group_payload:
    kg_abc
    ldr w14, [x1]
    add x9, x2, x9, lsl #3
    ldr x12, [x9]
    cmp x12, x11
    b.ne Lkg_stop
    cbz w14, 1f
    ldr x13, [x9, x14, lsl #3]
    str x13, [x2, x10, lsl #3]
    kg_next
1:  ldp x12, x13, [x9, #8]
    add x10, x2, x10, lsl #3
    stp x12, x13, [x10]
    kg_next

// Only a checked struct can occupy a mixed reference component.
// The sole staged reference is distinct from every local destination.
Lkg_mixed_make:
    kg_abc
    ldrh w12, [x1]
    ldrh w13, [x1, #2]
    add x9, x2, x9, lsl #3
    cbz w13, 1f
    ldr x14, [x2, x10, lsl #3]
    stp x11, x14, [x9]
    str xzr, [x3, x12, lsl #3]
    kg_next
1:  ldr x14, [x3, x10, lsl #3]
    stp x11, xzr, [x9]
    str x14, [x3, x12, lsl #3]
    str xzr, [x3, x10, lsl #3]
    kg_next

Lkg_mixed_tuple:
    kg_ab
    ldrh w12, [x1]
    ldrh w13, [x1, #2]
    ldr x14, [x3, x13, lsl #3]
    ldr x15, [x2, x10, lsl #3]
    str x14, [x3, x12, lsl #3]
    str x15, [x2, x9, lsl #3]
    str xzr, [x3, x13, lsl #3]
    kg_next

Lkg_mixed_copy:
    kg_abc
    ldrh w12, [x1]
    ldrh w13, [x1, #2]
    ldr x14, [x3, x13, lsl #3]
    ldr x15, [x2, x10, lsl #3]
    tbz w11, #1, 1f
    add x10, x10, #1
    add x11, x9, #1
    ldr x16, [x2, x10, lsl #3]
    str x16, [x2, x11, lsl #3]
1:  str x14, [x3, x12, lsl #3]
    str x15, [x2, x9, lsl #3]
    kg_next

Lkg_group_root:
    kg_abc
    ldr x12, [x2, x9, lsl #3]
    cmp x12, x11
    b.ne Lkg_stop
    ldrh w13, [x1]
    ldr x14, [x3, x13, lsl #3]
    str x14, [x3, x10, lsl #3]
    kg_next

Lkg_constant:
    ldrh w9, [x1, #4]
    ldr w10, [x1]
    add x12, x4, x10, lsl #4
    ldr x12, [x12, #8]
    str x12, [x2, x9, lsl #3]
    kg_next

Lkg_immediate:
    ldrh w9, [x1, #4]
    ldrsw x12, [x1]
    str x12, [x2, x9, lsl #3]
    kg_next

.macro kg_int op, immediate
    kg_ab
.if \immediate
    ldrsb w11, [x1, #8]
.else
    ldrh w11, [x1, #8]
    ldr x11, [x2, x11, lsl #3]
.endif
    ldr x10, [x2, x10, lsl #3]
.ifc \op,smull
    smull x12, w10, w11
    cmp x12, w12, sxtw
    b.ne Lkg_stop
.else
    \op w12, w10, w11
    b.vs Lkg_stop
    sxtw x12, w12
.endif
    str x12, [x2, x9, lsl #3]
    kg_next
.endm

Lkg_add:
    kg_int adds, 0
Lkg_add_imm:
    kg_int adds, 1
Lkg_sub:
    kg_int subs, 0
Lkg_sub_imm:
    kg_int subs, 1
Lkg_mul:
    kg_int smull, 0
Lkg_mul_imm:
    kg_int smull, 1

// The divisor occupies the full extension. Compute the quotient wide
// so MIN % -1 still faults in both arithmetic modes, before any write.
Lkg_rem_imm:
    kg_ab
    ldrsw x11, [x1]
    cbz x11, Lkg_stop
    ldr x10, [x2, x10, lsl #3]
    sxtw x10, w10
    sdiv x12, x10, x11
    cmp x12, w12, sxtw
    b.ne Lkg_stop
    msub x12, x12, x11, x10
    str x12, [x2, x9, lsl #3]
    kg_next

.macro kg_compare width, cond
    kg_abc
    ldr x10, [x2, x10, lsl #3]
    ldr x11, [x2, x11, lsl #3]
.if \width == 32
    cmp w10, w11
.else
    cmp x10, x11
.endif
    cset x12, \cond
    str x12, [x2, x9, lsl #3]
    kg_next
.endm

Lkg_lt:
    kg_compare 32, lt
Lkg_eq:
    kg_compare 32, eq

.macro kg_double op
    kg_abc
    ldr d0, [x2, x10, lsl #3]
    ldr d1, [x2, x11, lsl #3]
    \op d0, d0, d1
    str d0, [x2, x9, lsl #3]
    kg_next
.endm

Lkg_fadd:
    kg_double fadd
Lkg_fmul:
    kg_double fmul
Lkg_fsub:
    kg_double fsub
Lkg_fdiv:
    kg_double fdiv

// Unordered FCMP sets C and V, clears N and Z. The selected conditions
// (ls, mi, eq, gt) all produce false in that case.
.macro kg_float_test cc
    kg_abc
    ldr d0, [x2, x10, lsl #3]
    ldr d1, [x2, x11, lsl #3]
    fcmp d0, d1
    cset x12, \cc
    str x12, [x2, x9, lsl #3]
    kg_next
.endm

Lkg_binary:
    ldr w9, [x1]
    cmp w9, #{lt_u64}
    b.eq Lkg_lt_u64
    cmp w9, #{eq_u64}
    b.eq Lkg_eq_u64
    cmp w9, #{gt_f64}
    b.eq Lkg_gt_f64
    cmp w9, #{eq_f64}
    b.eq Lkg_eq_f64
    cmp w9, #{lt_f64}
    b.eq Lkg_lt_f64
    cmp w9, #{le_f64}
    b.eq Lkg_le_f64
    cmp w9, #{add_u64}
    b.ne Lkg_stop
    kg_abc
    ldr x11, [x2, x11, lsl #3]
    b Lkg_u64_sum
Lkg_le_f64:
    kg_float_test ls
Lkg_lt_f64:
    kg_float_test mi
Lkg_eq_f64:
    kg_float_test eq
Lkg_gt_f64:
    kg_float_test gt

Lkg_lt_u64:
    kg_compare 64, lo
Lkg_eq_u64:
    kg_compare 64, eq

// A signed C byte is expanded exactly as in the portable arm. Carry
// denotes unsigned overflow. Rust resolves it at this record.
Lkg_binary_imm:
    ldr w9, [x1]
    cmp w9, #{add_u64}
    b.ne Lkg_stop
    kg_ab
    ldrsb x11, [x1, #8]
Lkg_u64_sum:
    ldr x10, [x2, x10, lsl #3]
    adds x12, x10, x11
    b.cs Lkg_stop
    str x12, [x2, x9, lsl #3]
    kg_next

// Counted i32 loop. With polling, Rust owns both the update and
// the edge so a cancellation still observes the committed index.
Lkg_latch:
.if {cancellation}
    b Lkg_stop
.else
    kg_ab
    ldrsb w11, [x1, #8]
    ldr x12, [x2, x9, lsl #3]
    adds w12, w12, w11
    b.vs Lkg_stop
    sxtw x12, w12
    str x12, [x2, x9, lsl #3]
    ldr x13, [x2, x10, lsl #3]
    cmp x12, x13
    b.lt Lkg_jump
    kg_next
.endif

// Branch to the taken path. A conditional select would serialize the
// next fetch behind the data load and comparison even for a fallthrough.
Lkg_back:
.if {cancellation}
    b Lkg_stop
.endif
Lkg_jump:
    ldr w12, [x1]
    mov w13, #12
    umaddl x1, w12, w13, x0
    kg_fetch

Lkg_true:
    ldrh w9, [x1, #4]
    ldr x9, [x2, x9, lsl #3]
    cbnz x9, Lkg_jump
    kg_next

Lkg_false:
    ldrh w9, [x1, #4]
    ldr x9, [x2, x9, lsl #3]
    cbz x9, Lkg_jump
    kg_next

.macro kg_branch cond, immediate
    ldrh w9, [x1, #4]
.if \immediate
    ldrsb w10, [x1, #6]
.else
    ldrh w10, [x1, #6]
    ldr x10, [x2, x10, lsl #3]
.endif
    ldrb w11, [x1, #8]
    ldr x9, [x2, x9, lsl #3]
    cmp w9, w10
    cset w13, \cond
    cmp w13, w11
    b.ne Lkg_jump
    kg_next
.endm

Lkg_branch_lt:
    kg_branch lt, 0
Lkg_branch_lt_imm:
    kg_branch lt, 1
Lkg_branch_eq:
    kg_branch eq, 0

// Recover the live receiver in x12. Never project a tagged immediate
// as a pointer. w13 kind, w14 tag or flags, w15 auxiliary word.
.macro kg_header tagged
    kg_ab
    ldr x12, [x3, x9, lsl #3]
    cbz x12, Lkg_stop
    tbnz x12, #0, Lkg_stop
    ldrb w13, [x12, #1]
.if \tagged
    ldrh w14, [x12, #2]
.else
    ldrb w14, [x12]
.endif
    ldr w15, [x12, #4]
.endm

.macro kg_array
    kg_header 1
    cmp w13, #{array}
    b.ne Lkg_stop
    ldr x10, [x2, x10, lsl #3]
    cmp x10, x15
    b.hs Lkg_stop
    add x12, x12, #8
    ldrh w11, [x1, #8]
.endm

// The verified array element has no roots. The 64-bit payload is
// unaligned for all but every eighth element. Use ordinary A64 loads
// and stores for the payload, paired transfers only on the scalar bank.
.macro kg_wide_element
    kg_array
    cmp w14, #{wide_kind}
    b.ne Lkg_stop
    add x10, x10, x10, lsl #3
    add x12, x12, x10
    add x11, x2, x11, lsl #3
.endm

Lkg_array_wide_get:
    kg_wide_element
    ldrb w14, [x12, #8]
    cbz w14, Lkg_stop
    ldr x13, [x12]
    sub w14, w14, #1
    stp x14, x13, [x11]
    kg_next

Lkg_array_wide_set:
    kg_wide_element
    ldp x14, x13, [x11]
    cmp x14, #255
    b.hs Lkg_stop
    add w14, w14, #1
    str x13, [x12]
    strb w14, [x12, #8]
    kg_next

Lkg_array_ref:
    kg_array
    cmp w14, #{ref_kind}
    b.hi Lkg_stop
    b.ne Lkg_packed_read
    ldr x13, [x12, x10, lsl #3]
    cbz x13, Lkg_stop
    str x13, [x3, x11, lsl #3]
    kg_next

Lkg_array_scalar:
    kg_array
    cmp w14, #{bool_kind}
    b.ne 2f
    ldrb w13, [x12, x10]
    b 3f
2:  cmp w14, #{i32_kind}
    b.ne Lkg_stop
    ldrsw x13, [x12, x10, lsl #2]
3:  str x13, [x2, x11, lsl #3]
    kg_next

Lkg_array_set_scalar:
    kg_array
    ldr x13, [x2, x11, lsl #3]
    cmp w14, #{bool_kind}
    b.ne 2f
    cmp x13, #1
    b.hi Lkg_stop
    strb w13, [x12, x10]
    b 3f
2:  cmp w14, #{i32_kind}
    b.ne Lkg_stop
    cmp x13, w13, sxtw
    b.ne Lkg_stop
    str w13, [x12, x10, lsl #2]
3:  kg_next

Lkg_array_set_ref:
    cbnz w5, Lkg_stop
    kg_array
    cmp w14, #{ref_kind}
    b.hi Lkg_stop
    b.ne Lkg_packed_write
    ldr x13, [x3, x11, lsl #3]
    cbz x13, Lkg_stop
    str x13, [x12, x10, lsl #3]
    kg_next

// Only the linker writes the one-based StorageSite index. For a nested
// enum, w14 receives the enclosing tag. For an array check the physical
// width in w14 before touching the initialized scalar tail.
// w15 last tag, w16 payload tag (65536 if absent) with bit 31 set for
// dense child ranks, w17 extra codes.
.macro kg_storage_site nested
    ldr w9, [x1]
.if \nested
    and w9, w9, #0x7fffffff
.endif
    cbz w9, Lkg_stop
    sub w9, w9, #1
    add x9, x6, x9, lsl #4
.if \nested
    ldrh w14, [x9, #2]
.else
    ldrh w8, [x9, #4]
    cmp w14, w8
    b.ne Lkg_stop
.endif
    ldrh w15, [x9, #6]
    ldp w16, w17, [x9, #8]
.endm

// Dense ranks may use D800..DFFF. Only raw Unicode excludes this interval.
// The original tag word survives in a lane no longer needed for addressing.
.macro kg_valid_payload encoded
    tbnz \encoded, #31, 7f
    lsr w9, w8, #11
    cmp w9, #27
    b.eq Lkg_stop
7:
.endm

// Only raw Char has extra > 1 without the rank bit. Move the entire
// trailing interval, including empty variants after the payload, across
// its surrogate gap. w13 is a zero-based ordinal in both directions.
.macro kg_char_gap encoded, decode
    tbnz \encoded, #31, 8f
    cmp w17, #1
    b.ls 8f
.if \decode
    mov w8, #0xd800
.else
    mov w8, #0xe000
.endif
    add w8, w16, w8
    cmp w13, w8
    b.lo 8f
.if \decode
    add x13, x13, #0x800
.else
    sub w13, w13, #0x800
.endif
8:
.endm

Lkg_packed_read:
    kg_storage_site 0
    cmp w14, #{byte_kind}
    b.ne 1f
    ldrb w13, [x12, x10]
    b 3f
1:  cmp w14, #{half_kind}
    b.ne 2f
    ldrh w13, [x12, x10, lsl #1]
    b 3f
2:  cmp w14, #{word_kind}
    b.ne Lkg_stop
    ldr w13, [x12, x10, lsl #2]
3:  cbz w13, Lkg_stop
    sub w13, w13, #1
Lkg_decode_ordinal:
    mov w10, w16
    and w16, w16, #0x7fffffff
    subs w8, w13, w16
    b.lo 4f
    cmp w8, w17
    b.ls 5f
    sub w13, w13, w17
4:  cmp w13, w15
    b.hi Lkg_stop
    lsl x13, x13, #{tag_shift}
    orr x13, x13, #{inline_tag}
    b 6f
5:  cmp w16, w15
    b.hi Lkg_stop
    kg_valid_payload w10
    lsl x13, x16, #{tag_shift}
    orr x13, x13, x8, lsl #{payload_shift}
    orr x13, x13, #{inline_payload}
6:  str x13, [x3, x11, lsl #3]
    kg_next

// Convert a checked immediate to a zero-based ordinal. Preserve x10
// (array index or staged root), x12 and w14 until the final commit.
.macro kg_encode_ordinal
    tbz x13, #0, Lkg_stop
    mov w11, w16
    and w16, w16, #0x7fffffff
    ubfx x9, x13, #{tag_shift}, #16
    cmp w9, w15
    b.hi Lkg_stop
    cmp w9, w16
    b.eq 1f
    tbnz x13, #1, Lkg_stop
    csel w8, w17, wzr, hi
    add w13, w9, w8
    b 2f
1:  tbz x13, #1, Lkg_stop
    lsr x8, x13, #{payload_shift}
    cmp x8, x17
    b.hi Lkg_stop
    kg_valid_payload w11
    add w13, w16, w8
2:
.endm

Lkg_packed_write:
    kg_storage_site 0
    ldr x13, [x3, x11, lsl #3]
    kg_encode_ordinal
    add w13, w13, #1
    cmp w14, #{byte_kind}
    b.ne 3f
    strb w13, [x12, x10]
    kg_next
3:  cmp w14, #{half_kind}
    b.ne 4f
    strh w13, [x12, x10, lsl #1]
    kg_next
4:  cmp w14, #{word_kind}
    b.ne Lkg_stop
    str w13, [x12, x10, lsl #2]
    kg_next

// Only packed fields. Wide tails and other shapes always return.
// A and B are receiver and source/destination. The linked extension
// contains a bank-local index and, for a boxed variant, its exact tag.
// Structs carry the allocation epoch instead. Check their semantic flag.
.macro kg_field scalar, write, variant
    kg_header \variant
    ldrh w17, [x1]
.if \variant
    ldrh w16, [x1, #2]
    cmp w16, w14
    b.ne Lkg_stop
.else
    tst w14, #{structure}
    b.eq Lkg_stop
.endif
    cmp w13, #{fields}
    b.ne Lkg_stop
.if \write
    tst w14, #{readonly}
    b.ne Lkg_stop
.endif
.if \scalar
    cmp w17, w15, lsr #16
    b.hs Lkg_stop
    and w15, w15, #0xffff
    add x12, x12, x15, lsl #3
.else
    and w15, w15, #0xffff
    cmp w17, w15
    b.hs Lkg_stop
.endif
    add x12, x12, #8
.endm

// Extract an immediate scalar without leaving the register window.
// The linked operand is (expected variant, bank offset). A boxed
// receiver or an inactive payload still belongs to the ordinary reader.
Lkg_enum_scalar:
    kg_ab
    ldr x12, [x3, x9, lsl #3]
    tbz x12, #0, Lkg_stop
    tbz x12, #1, Lkg_stop
    ldr w13, [x1]
    ubfx x14, x12, #{tag_shift}, #16
    cmp w13, w14, lsl #16
    b.ne Lkg_stop
    asr x12, x12, #{payload_shift}
    str x12, [x2, x10, lsl #3]
    kg_next

// Only a direct reference forwards its receiver. A nested payload shares
// the array decoder once its dense child rank has been expanded.
Lkg_enum_ref:
    ldrb w11, [x1, #8]
    cbz w11, Lkg_boxed_field
    cmp w11, #{direct_payload}
    b.ne Lkg_nested_ref
    kg_ab
    ldr x12, [x3, x9, lsl #3]
    cbz x12, Lkg_stop
    tbnz x12, #0, Lkg_stop
    str x12, [x3, x10, lsl #3]
    kg_next

Lkg_nested_ref:
    cmp w11, #{nested_payload}
    b.ne Lkg_stop
    kg_ab
    ldr x13, [x3, x9, lsl #3]
    mov w11, w10
    tbz x13, #0, Lkg_stop
    tbz x13, #1, Lkg_stop
    kg_storage_site 1
    ubfx x8, x13, #{tag_shift}, #16
    cmp w8, w14
    b.ne Lkg_stop
    lsr x13, x13, #{payload_shift}
    kg_char_gap w16, 1
    cmp x13, w13, uxtw
    b.ne Lkg_stop
    b Lkg_decode_ordinal

Lkg_boxed_field:
    kg_field 0, 0, 1
    b Lkg_read_ref

Lkg_ref_field:
    kg_field 0, 0, 0
Lkg_read_ref:
    ldr x13, [x12, x17, lsl #3]
    str x13, [x3, x10, lsl #3]
    kg_next

Lkg_scalar_field:
    kg_field 1, 0, 0
    ldr x13, [x12, x17, lsl #3]
    str x13, [x2, x10, lsl #3]
    kg_next

Lkg_set_scalar:
    kg_field 1, 1, 0
    ldr x13, [x2, x10, lsl #3]
    str x13, [x12, x17, lsl #3]
    kg_next

Lkg_set_ref:
    cbnz w5, Lkg_stop
    kg_field 0, 1, 0
    ldr x13, [x3, x10, lsl #3]
    str x13, [x12, x17, lsl #3]
    kg_next

// The linker puts the tag in A only when there are no outgoing roots.
Lkg_make_tag:
    ldrh w9, [x1, #4]
    ldrh w11, [x1, #8]
    lsl x9, x9, #{tag_shift}
    orr x9, x9, #{inline_tag}
    str x9, [x3, x11, lsl #3]
    kg_next

Lkg_make_scalar:
    kg_abc
    ldr x12, [x2, x10, lsl #3]
    // Match GcSlot::inline_enum: either zero-extended u32 or signed i32.
    cmp x12, w12, uxtw
    b.eq 1f
    cmp x12, w12, sxtw
    b.ne Lkg_stop
1:  lsl x9, x9, #{tag_shift}
    orr x9, x9, #{inline_payload}
    orr x9, x9, x12, lsl #{payload_shift}
    str x9, [x3, x11, lsl #3]
    kg_next

// A is the sole outgoing root and C is a local. Publish before clearing.
Lkg_make_ref:
    cbnz w5, Lkg_stop
    ldr w8, [x1]
    tbnz w8, #31, Lkg_nested_make
    ldrh w9, [x1, #4]
    ldrh w11, [x1, #8]
    ldr x12, [x3, x9, lsl #3]
    str x12, [x3, x11, lsl #3]
    str xzr, [x3, x9, lsl #3]
    kg_next

Lkg_nested_make:
    ldrh w10, [x1, #4]
    ldr x13, [x3, x10, lsl #3]
    kg_storage_site 1
    kg_encode_ordinal
    kg_char_gap w11, 0
    lsl x14, x14, #{tag_shift}
    orr x13, x14, x13, lsl #{payload_shift}
    orr x13, x13, #{inline_payload}
    ldrh w11, [x1, #8]
    str x13, [x3, x11, lsl #3]
    str xzr, [x3, x10, lsl #3]
    kg_next

Lkg_test:
    kg_ab
    ldr x12, [x3, x9, lsl #3]
    cbz x12, Lkg_stop
    ldrb w16, [x1, #8]
    tbnz x12, #0, 2f
    cbz w16, 1f
    sub w13, w16, #1
    b 3f
1:  ldrh w13, [x12, #2]
    b 3f
2:  ubfx x13, x12, #{tag_shift}, #16
    add w17, w13, #1
    cmp w17, w16
    b.eq Lkg_stop
3:  ldrh w14, [x1, #2]
    ldrh w15, [x1]
    cmp w13, w14
    b.hi Lkg_stop
    cmp w13, w15
    cset x13, eq
    str x13, [x2, x10, lsl #3]
    kg_next

.purgem kg_field
.purgem kg_valid_payload
.purgem kg_char_gap
.purgem kg_encode_ordinal
.purgem kg_storage_site
.purgem kg_wide_element
.purgem kg_array
.purgem kg_header
.purgem kg_branch
.purgem kg_float_test
.purgem kg_double
.purgem kg_compare
.purgem kg_int
.purgem kg_abc
.purgem kg_ab
.purgem kg_next
.purgem kg_fetch

// A private relative table. Unhandled keys return without committing.
// The assembler rejects a key out of order or a duplicate entry.
.set Lkg_next_key, 0
.macro kg_entry key, target
    .rept (\key - Lkg_next_key)
        .long Lkg_stop - Lkg_table
    .endr
    .long \target - Lkg_table
    .set Lkg_next_key, \key + 1
.endm

Lkg_table:
