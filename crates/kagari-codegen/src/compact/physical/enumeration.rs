//! The standalone word, dense array code and nested rank have different
//! zero points. Transcode only at their actual storage boundaries.
use super::{
    Bin, Emit, Math,
    memory::{Area, Effect, Load, Memory, Recovery, add, bin, bits, cmp, scalar_arg, write},
};
use crate::{compact::invalid, diagnostic::BackendCompileError};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    heap,
    jit::{CallArgs, EnumOp, EnumPayload, Home, JitSlot, TagStorage},
    layout::storage::{PackedEnum, SURROGATE_COUNT},
    numeric_exec::payload::comparison::Comparison,
};

pub(super) fn prefix(tag: u16) -> i64 {
    (heap::INLINE | (usize::from(tag) << heap::TAG_SHIFT)) as i64
}

fn empty<B: Emit>(b: &mut B, tag: B::V) -> B::V {
    let field = bin(b, Bin::Shl, tag, i64::from(heap::TAG_SHIFT));
    bin(b, Bin::Or, field, heap::INLINE as i64)
}

pub(super) fn immediate<B: Emit>(b: &mut B, tag: u16, scalar: B::V) -> B::V {
    let high = bin(b, Bin::Shl, scalar, i64::from(heap::PAYLOAD_SHIFT));
    bin(b, Bin::Or, high, prefix(tag) | heap::HAS_PAYLOAD as i64)
}

fn inline_tag<B: Emit>(b: &mut B, word: B::V) -> B::V {
    let shifted = bin(
        b,
        Bin::Shr { signed: false },
        word,
        i64::from(heap::TAG_SHIFT),
    );
    bin(b, Bin::And, shifted, i64::from(u16::MAX))
}

fn payload<B: Emit>(b: &mut B, word: B::V) -> B::V {
    bin(
        b,
        Bin::Shr { signed: true },
        word,
        i64::from(heap::PAYLOAD_SHIFT),
    )
}

pub(super) fn pointer<B: Emit>(b: &mut B, word: B::V) -> B::V {
    let flag = bin(b, Bin::And, word, heap::INLINE as i64);
    cmp(b, Comparison::Eq, flag, 0)
}

fn tag<B: Memory>(b: &mut B, word: B::V, storage: TagStorage) -> B::V {
    let ordinal = inline_tag(b, word);
    match storage {
        TagStorage::Immediate => ordinal,
        TagStorage::Direct(index) => {
            let object = pointer(b, word);
            let index = b.int(64, i64::from(index));
            b.select(object, index, ordinal)
        }
        TagStorage::Header => {
            let object = pointer(b, word);
            b.load_or(
                object,
                word,
                Load {
                    area: Area::Header,
                    bits: 16,
                    offset: heap::TAG as i32,
                },
                ordinal,
            )
        }
    }
}

// try_join can forward a scalar Err immediate into an otherwise boxed
// layout. A tag proof alone does not prove that a tail can be dereferenced.
pub(super) fn selected_scalar<B: Memory>(b: &mut B, word: B::V, offset: i32) -> B::V {
    let scalar = payload(b, word);
    let object = pointer(b, word);
    b.load_or(
        object,
        word,
        Load {
            area: Area::Field,
            bits: 64,
            offset,
        },
        scalar,
    )
}

/// Canonical immediates contain zero high bits on empty variants. For an
/// ordinal after the payload domain, skip that entire range of extra codes.
pub(super) fn pack<B: Emit>(b: &mut B, layout: PackedEnum, word: B::V) -> B::V {
    let tag = inline_tag(b, word);
    let base = add(b, tag, 1);
    let Some((index, domain)) = layout.payload() else {
        return base;
    };
    let mut extra = bin(
        b,
        Bin::Shr { signed: false },
        word,
        i64::from(heap::PAYLOAD_SHIFT),
    );
    if u32::from(index) + 1 < layout.variants() {
        let after = cmp(b, Comparison::Gt, tag, i64::from(index));
        let span = b.int(64, i64::from(domain.max_bits()));
        extra = b.select(after, span, extra);
    }
    b.bin(Bin::Arithmetic(Math::Add), base, extra)
}

/// Accept only initialized storage. The unsigned difference tests both
/// ends of the payload interval with one comparison.
pub(super) fn unpack<B: Emit>(b: &mut B, layout: PackedEnum, code: B::V) -> B::V {
    let ordinal = add(b, code, -1);
    let Some((index, domain)) = layout.payload() else {
        return empty(b, ordinal);
    };
    let span = i64::from(domain.max_bits());
    let bits = add(b, ordinal, -i64::from(index));
    let active = cmp(b, Comparison::Le, bits, span);
    let value = immediate(b, index, bits);
    let tag = if u32::from(index) + 1 == layout.variants() {
        ordinal
    } else {
        let after = add(b, ordinal, -span);
        if index == 0 {
            after
        } else {
            let before = cmp(b, Comparison::Lt, ordinal, i64::from(index));
            b.select(before, ordinal, after)
        }
    };
    let empty = empty(b, tag);
    b.select(active, value, empty)
}

// Only the first Char interval has a surrogate gap. Child ranks are dense.
fn rank<B: Emit>(b: &mut B, layout: PackedEnum, word: B::V) -> B::V {
    let code = pack(b, layout, word);
    let ordinal = add(b, code, -1);
    let Some(start) = layout.rank_gap() else {
        return ordinal;
    };
    let after = cmp(
        b,
        Comparison::Ge,
        ordinal,
        i64::from(start + SURROGATE_COUNT),
    );
    let shifted = add(b, ordinal, -i64::from(SURROGATE_COUNT));
    b.select(after, shifted, ordinal)
}

fn child<B: Emit>(b: &mut B, layout: PackedEnum, rank: B::V) -> B::V {
    let ordinal = if let Some(start) = layout.rank_gap() {
        let after = cmp(b, Comparison::Ge, rank, i64::from(start));
        let shifted = add(b, rank, i64::from(SURROGATE_COUNT));
        b.select(after, shifted, rank)
    } else {
        rank
    };
    let code = add(b, ordinal, 1);
    unpack(b, layout, code)
}

fn construct<B: Memory>(
    b: &mut B,
    pc: usize,
    dst: u32,
    tag: u16,
    payload: EnumPayload,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    if !b.direct_window() {
        let args = match payload {
            EnumPayload::Empty => CallArgs::default(),
            EnumPayload::Root(args) | EnumPayload::Nested { args, .. } => args,
            EnumPayload::Scalar(scalars) => CallArgs {
                scalars,
                ..Default::default()
            },
        };
        return b.consume(pc, args, cancel);
    }
    let value = match payload {
        EnumPayload::Empty => b.int(64, prefix(tag)),
        EnumPayload::Root(args) => b.root_arg(args, 0)?,
        EnumPayload::Scalar(scalars) => {
            if scalars.count != 1 {
                return Err(invalid("invalid immediate scalar payload"));
            }
            let x = bits(b, scalar_arg(scalars, b.body(), 0)?)?;
            immediate(b, tag, x)
        }
        EnumPayload::Nested { args, child } => {
            if args.roots != 1 || args.scalars.count != 0 {
                return Err(invalid("invalid nested enum input"));
            }
            let word = b.root_arg(args, 0)?;
            let x = rank(b, child, word);
            immediate(b, tag, x)
        }
    };
    b.set_root(dst, value)?;
    if matches!(payload, EnumPayload::Empty) {
        let tag = b.int(64, i64::from(tag));
        let zero = b.int(64, 0);
        b.bind_immediate(dst, [tag, zero]);
    }
    b.retire()
}

fn read_tag<B: Emit>(
    b: &mut B,
    dst: u32,
    ordinal: B::V,
    expected: Option<u16>,
) -> Result<(), BackendCompileError> {
    if let Some(n) = expected {
        let matches = cmp(b, Comparison::Eq, ordinal, i64::from(n));
        b.define(dst, ValueType::Bool, matches)
    } else {
        b.define(dst, ValueType::I64, ordinal)
    }
}

fn ordinal<B: Emit>(b: &mut B, id: u32) -> Result<B::V, BackendCompileError> {
    let (ValueType::U64, word) = b.scalar(id)? else {
        return Err(invalid("invalid enum ordinal"));
    };
    Ok(word)
}

pub fn emit<B: Memory>(
    b: &mut B,
    pc: usize,
    dst: u32,
    op: EnumOp,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let scalar = JitSlot::Scalar(dst);
    let root = JitSlot::Root(dst);
    let (miss, effect) = match op {
        EnumOp::Immediate { tag } => {
            let word = b.int(64, prefix(tag));
            return b.set_root(dst, word);
        }
        EnumOp::Construct { tag, payload } => return construct(b, pc, dst, tag, payload, cancel),
        EnumOp::PairTag {
            receiver, expected, ..
        } => {
            let value = ordinal(b, receiver)?;
            return read_tag(b, dst, value, expected);
        }
        EnumOp::PairPayload {
            receiver,
            payload,
            tag,
            ..
        }
        | EnumOp::GroupRoot {
            receiver,
            payload,
            tag,
        } => {
            let miss = if b.guards().selected(pc) {
                None
            } else {
                let miss = b.cold();
                let value = ordinal(b, receiver)?;
                let valid = cmp(b, Comparison::Eq, value, i64::from(tag));
                b.require(valid, miss);
                Some(miss)
            };
            let (input, output) = if let EnumOp::PairPayload { offset, .. } = op {
                let homes = &b.body().ssa.homes;
                if !matches!(offset, 1 | 2)
                    || matches!((homes.get(receiver as usize),homes.get(payload as usize)),
                    (Some(Home::Scalar(r)),Some(Home::Scalar(p))) if r.checked_add(offset)!=Some(*p))
                {
                    return Err(invalid("invalid enum component offset"));
                }
                let (ty, v) = b.scalar(payload)?;
                b.define(dst, ty, v)?;
                (JitSlot::Scalar(payload), scalar)
            } else {
                let word = b.root(payload)?;
                b.set_root(dst, word)?;
                (JitSlot::Root(payload), root)
            };
            (
                miss,
                Effect::new(pc, &[JitSlot::Scalar(receiver), input], output),
            )
        }
        EnumOp::Tag {
            receiver,
            storage,
            expected,
        } => {
            if storage == TagStorage::Immediate
                && let Some([tag, _]) = b.immediate(receiver)
            {
                return read_tag(b, dst, tag, expected);
            }
            if !b.direct_heap() {
                return b.effect_at(
                    Recovery::Always,
                    Effect::new(pc, &[JitSlot::Root(receiver)], scalar),
                );
            }
            let word = b.root(receiver)?;
            // A direct application has exactly one object variant.
            // Every other case is its complete canonical empty word.
            // Only an ordinal request needs to decode both carriers.
            if let (TagStorage::Direct(object), Some(case)) = (storage, expected) {
                let matches = if case == object {
                    pointer(b, word)
                } else {
                    cmp(b, Comparison::Eq, word, prefix(case))
                };
                return b.define(dst, ValueType::Bool, matches);
            }
            if let (TagStorage::Immediate, Some(case)) = (storage, expected) {
                // Test the ordinal in place, ignoring the payload and both flags.
                let mask = i64::from(u16::MAX) << heap::TAG_SHIFT;
                let masked = bin(b, Bin::And, word, mask);
                let matches = cmp(
                    b,
                    Comparison::Eq,
                    masked,
                    i64::from(case) << heap::TAG_SHIFT,
                );
                return b.define(dst, ValueType::Bool, matches);
            }
            let value = tag(b, word, storage);
            return read_tag(b, dst, value, expected);
        }
        EnumOp::Direct { receiver }
        | EnumOp::Scalar { receiver, .. }
        | EnumOp::Nested { receiver, .. } => {
            if matches!(op, EnumOp::Scalar { .. })
                && b.guards().selected(pc)
                && let Some([_, payload]) = b.immediate(receiver)
            {
                return write(b, dst, payload, false);
            }
            let output = if matches!(op, EnumOp::Scalar { .. }) {
                scalar
            } else {
                root
            };
            let effect = Effect::new(pc, &[JitSlot::Root(receiver)], output);
            if !b.direct_heap() {
                return b.effect_at(Recovery::Always, effect);
            }
            let word = b.root(receiver)?;
            let miss = if b.guards().selected(pc) {
                None
            } else {
                let valid = match op {
                    EnumOp::Direct { .. } => pointer(b, word),
                    EnumOp::Scalar { tag, .. } | EnumOp::Nested { tag, .. } => {
                        let actual = inline_tag(b, word);
                        cmp(b, Comparison::Eq, actual, i64::from(tag))
                    }
                    _ => unreachable!(),
                };
                let miss = b.cold();
                b.require(valid, miss);
                Some(miss)
            };
            match op {
                EnumOp::Direct { .. } => b.set_root(dst, word)?,
                EnumOp::Scalar { .. } => {
                    let value = payload(b, word);
                    write(b, dst, value, false)?;
                }
                EnumOp::Nested { child: layout, .. } => {
                    let rank = payload(b, word);
                    let word = child(b, layout, rank);
                    b.set_root(dst, word)?;
                }
                _ => unreachable!(),
            }
            (miss, effect)
        }
    };
    if let Some(miss) = miss {
        b.effect_at(Recovery::Inactive(miss), effect)?;
    }
    Ok(())
}
