//! Lower one checked access at a time. Bounds precede vacancy. A store
//! contains no callback or guard between its first and last physical write.
use super::{
    Bin, Math, enumeration,
    memory::{
        Area, Effect, Load, Memory, Receiver, Recovery, add, bin, bits, cmp, decode, scalar_arg,
        write,
    },
};
use crate::{
    compact::{guards::ArrayBounds, invalid},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::representation::{ValueType, builtin_representation},
    heap::{self, ArrayKind},
    jit::{
        CallArgs, FieldLayout, FieldShape, InstalledOp, JitBody, JitSlot, JitTrap, ProductTransfer,
        Transfer,
    },
    layout::{
        logical::Kind,
        storage::{ArrayStorage, PackedEnum, Product},
        transport::{GroupLayout, ScalarGroup},
    },
    numeric_exec::payload::comparison::Comparison,
};

fn effect(pc: usize, index: Option<u32>, transfer: Transfer) -> Effect {
    let (input, output) = match transfer {
        Transfer::ReadRoot(dst) => (JitSlot::Empty, JitSlot::Root(dst)),
        Transfer::WriteRoot(src) => (JitSlot::Root(src), JitSlot::Empty),
        Transfer::ReadScalar(dst) => (JitSlot::Empty, JitSlot::Scalar(dst)),
        Transfer::WriteScalar(src) => (JitSlot::Scalar(src), JitSlot::Empty),
        Transfer::ReadGroup(ids) => (JitSlot::Empty, JitSlot::Group(ids, None)),
        Transfer::WriteGroup(ids) => (JitSlot::Group(ids, None), JitSlot::Empty),
    };
    Effect::new(
        pc,
        &[index.map_or(JitSlot::Empty, JitSlot::Scalar), input],
        output,
    )
}

fn field_word<B: Memory>(b: &mut B, ptr: B::V, offset: i32) -> B::V {
    b.load(
        ptr,
        Load {
            area: Area::Field,
            bits: 64,
            offset,
        },
    )
}

pub fn field<B: Memory>(
    b: &mut B,
    pc: usize,
    receiver: u32,
    layout: FieldLayout,
    transfer: Transfer,
) -> Result<(), BackendCompileError> {
    let offset = layout
        .offset(b.target(), transfer)
        .ok_or_else(|| invalid("invalid managed field transfer"))?;
    if !b.direct_heap()
        || (matches!(layout.shape, FieldShape::Variant(_)) && !b.target().inline_enum())
    {
        return b.effect_at(Recovery::Always, effect(pc, None, transfer));
    }
    let ptr = b.root(receiver)?;
    let variant = matches!(layout.shape, FieldShape::Variant(_));
    let miss = if let FieldShape::Variant(tag) = layout.shape
        && !b.guards().selected(pc)
    {
        let miss = b.cold();
        let live = cmp(b, Comparison::NotEq, ptr, 0);
        let pointer = enumeration::pointer(b, ptr);
        let object = b.bin(Bin::And, live, pointer);
        b.require(object, miss);
        let header = b.load(
            ptr,
            Load {
                area: Area::Header,
                bits: 64,
                offset: 0,
            },
        );
        let mask = !0xff_i64 | i64::from(heap::STRUCT | heap::TUPLE);
        let expected = (i64::from(layout.refs) << 32)
            | (i64::from(layout.scalars) << 48)
            | (i64::from(heap::FIELDS) << 8)
            | (i64::from(tag) << 16);
        let shape = bin(b, Bin::And, header, mask);
        let valid = cmp(b, Comparison::Eq, shape, expected);
        b.require(valid, miss);
        Some(miss)
    } else {
        None
    };
    match transfer {
        Transfer::ReadRoot(dst) => {
            let bits = b.target().root_bits();
            let word = b.load(
                ptr,
                Load {
                    area: Area::Field,
                    bits,
                    offset,
                },
            );
            let word = b.resize(word, 64, false);
            b.set_root(dst, word)?;
        }
        Transfer::WriteRoot(src) => {
            let word = b.root(src)?;
            let word = b.resize(word, b.target().root_bits(), false);
            b.store(ptr, offset, Area::Field, word);
            // Only a new edge can make this parent need another scan.
            if b.immediate(src).is_none() {
                barrier(b, ptr, None);
            }
        }
        Transfer::ReadScalar(dst) => {
            let value = if variant && miss.is_none() && layout.refs == 0 && layout.scalars == 1 {
                enumeration::selected_scalar(b, ptr, offset)
            } else {
                field_word(b, ptr, offset)
            };
            write(b, dst, value, false)?;
        }
        Transfer::WriteScalar(src) => {
            let word = bits(b, src)?;
            b.store(ptr, offset, Area::Field, word);
        }
        Transfer::ReadGroup(ids) | Transfer::WriteGroup(ids) => {
            for (lane, &id) in ids.as_slice().iter().enumerate() {
                let offset = offset + 8 * lane as i32;
                if matches!(transfer, Transfer::ReadGroup(_)) {
                    let word = field_word(b, ptr, offset);
                    write(b, id, word, false)?;
                } else {
                    let word = bits(b, id)?;
                    b.store(ptr, offset, Area::Field, word);
                }
            }
        }
    }
    if let Some(miss) = miss {
        b.effect_at(Recovery::Retry(miss), effect(pc, None, transfer))?;
    }
    Ok(())
}

pub fn check_wide(
    body: &JitBody,
    storage: ArrayStorage,
    ids: ScalarGroup<u32>,
) -> Result<(), BackendCompileError> {
    let wide = storage
        .wide()
        .ok_or_else(|| invalid("expected wide array storage"))?;
    let expected = GroupLayout::Enum(wide).types().map(builtin_representation);
    if ids.map(|id| body.value_type(id)) != expected.map(Some) {
        return Err(invalid("invalid wide element components"));
    }
    Ok(())
}

pub fn repeat<B: Memory>(
    b: &mut B,
    pc: usize,
    dst: u32,
    storage: ArrayStorage,
    value: JitSlot,
    count: u32,
) -> Result<(), BackendCompileError> {
    match value {
        JitSlot::Group(words, None) if storage.physical() == ArrayKind::Product => {
            let body = b.body();
            let fields = body
                .root_type(dst)
                .and_then(|ty| ty.array_element())
                .and_then(|ty| body.ssa.applications.as_ref()?.values.get(ty))
                .filter(|value| value.kind == Kind::Product)
                .map(|value| &value.cases[0].fields)
                .ok_or_else(|| invalid("missing product array repeat layout"))?;
            if fields.len() != words.width() || fields.iter().zip(words.as_slice()).any(|(f,&id)| {
                !matches!(f.kind, Kind::Scalar(ty) if body.value_type(id) == Some(builtin_representation(ty)))
            }) {
                return Err(invalid("invalid product array repeat input"));
            }
        }
        JitSlot::Group(words, None) => check_wide(b.body(), storage, words)?,
        JitSlot::Root(_) => {}
        JitSlot::Scalar(_) if storage.wide().is_none() => {}
        _ => return Err(invalid("invalid array repeat input")),
    }
    b.effect_at(
        Recovery::Always,
        Effect::new(pc, &[value, JitSlot::Scalar(count)], JitSlot::Root(dst)),
    )
}

enum Move<V> {
    Read(JitSlot),
    Write(V),
    WriteWide { tag: V, payload: V },
}

struct Index<V> {
    pc: usize,
    receiver: Receiver,
    position: u32,
    kind: ArrayKind,
    packed: Option<PackedEnum>,
    action: Move<V>,
}

pub fn array<B: Memory>(
    b: &mut B,
    pc: usize,
    receiver: u32,
    index: u32,
    storage: ArrayStorage,
    transfer: Transfer,
) -> Result<(), BackendCompileError> {
    if !transfer.matches_array(storage) {
        return Err(invalid("invalid managed array transfer"));
    }
    if let Transfer::ReadGroup(ids) | Transfer::WriteGroup(ids) = transfer {
        check_wide(b.body(), storage, ids)?;
    }
    if !b.direct_heap() {
        return b.effect_at(Recovery::Always, effect(pc, Some(index), transfer));
    }
    let action = match transfer {
        Transfer::ReadRoot(dst) => Move::Read(JitSlot::Root(dst)),
        Transfer::ReadScalar(dst) => Move::Read(JitSlot::Scalar(dst)),
        Transfer::ReadGroup(dst) => Move::Read(JitSlot::Group(dst, None)),
        Transfer::WriteRoot(src) => Move::Write(b.root(src)?),
        Transfer::WriteScalar(src) => Move::Write(b.read_bits(src)?.1),
        Transfer::WriteGroup(ScalarGroup::Two([tag, payload])) => Move::WriteWide {
            tag: bits(b, tag)?,
            payload: bits(b, payload)?,
        },
        Transfer::WriteGroup(_) => return Err(invalid("invalid wide array store")),
    };
    indexed(
        b,
        Index {
            pc,
            receiver: Receiver::Local(receiver),
            position: index,
            kind: storage.physical(),
            packed: storage.packed(),
            action,
        },
    )
}

/// An installed Buffer operation uses already evaluated Native arguments.
/// After the call poll, bounds and vacancy faults are terminal at this PC.
pub fn buffer<B: Memory>(
    b: &mut B,
    pc: usize,
    op: &InstalledOp,
    args: CallArgs,
    result: JitSlot,
    poll_exit: impl FnOnce(&mut B, usize) -> Result<(), BackendCompileError>,
) -> Result<(), BackendCompileError> {
    let arg = |b: &B, index| scalar_arg(args.scalars, b.body(), index);
    let position = arg(b, 0)?;
    let (kind, packed, action) = match (op, result) {
        (InstalledOp::ReadProduct { layout, .. }, JitSlot::Group(ids, None)) => {
            return buffer_product(b, pc, args, position, layout, Some(ids), poll_exit);
        }
        (InstalledOp::WriteProduct { layout, .. }, JitSlot::Empty) => {
            return buffer_product(b, pc, args, position, layout, None, poll_exit);
        }
        (InstalledOp::Read(kind @ ArrayKind::Wide), JitSlot::Group(ScalarGroup::Two(_), None))
        | (InstalledOp::Read(kind @ ArrayKind::Ref), JitSlot::Root(_)) => {
            (*kind, None, Move::Read(result))
        }
        (InstalledOp::Read(kind), JitSlot::Scalar(_))
            if !matches!(
                kind,
                ArrayKind::Ref
                    | ArrayKind::Never
                    | ArrayKind::Unit
                    | ArrayKind::Wide
                    | ArrayKind::Product
            ) =>
        {
            (*kind, None, Move::Read(result))
        }
        (InstalledOp::ReadPacked(layout), JitSlot::Root(_)) => {
            (layout.kind(), Some(*layout), Move::Read(result))
        }
        (InstalledOp::Write(ArrayKind::Wide), JitSlot::Empty) => (
            ArrayKind::Wide,
            None,
            Move::WriteWide {
                tag: bits(b, arg(b, 1)?)?,
                payload: bits(b, arg(b, 2)?)?,
            },
        ),
        (InstalledOp::WritePacked(layout), JitSlot::Empty) => (
            layout.kind(),
            Some(*layout),
            Move::Write(b.root_arg(args, 1)?),
        ),
        (InstalledOp::Write(ArrayKind::Ref), JitSlot::Empty) => {
            (ArrayKind::Ref, None, Move::Write(b.root_arg(args, 1)?))
        }
        (InstalledOp::Write(kind), JitSlot::Empty)
            if !matches!(
                kind,
                ArrayKind::Wide | ArrayKind::Never | ArrayKind::Product
            ) =>
        {
            (*kind, None, Move::Write(b.read_bits(arg(b, 1)?)?.1))
        }
        _ => return Err(invalid("invalid installed indexed operation")),
    };
    indexed(
        b,
        Index {
            pc,
            receiver: Receiver::Window(args),
            position,
            kind,
            packed,
            action,
        },
    )
}

pub fn length<B: Memory>(b: &mut B, ptr: B::V) -> B::V {
    let count = b.load(
        ptr,
        Load {
            area: Area::Header,
            offset: heap::AUX as i32,
            bits: 32,
        },
    );
    b.resize(count, 64, false)
}

pub fn store_wide<B: Memory>(b: &mut B, base: B::V, offset: i32, tag: B::V, payload: B::V) {
    let code = add(b, tag, 1);
    let byte = b.resize(code, 8, false);
    b.store(base, offset, Area::Unaligned, payload);
    b.store(base, offset + 8, Area::Elements, byte);
}

struct CheckedIndex<V> {
    ptr: V,
    position: V,
    limit: Option<V>,
}

fn checked_index<B: Memory>(
    b: &mut B,
    pc: usize,
    receiver: Receiver,
    position: u32,
) -> Result<CheckedIndex<B::V>, BackendCompileError> {
    let ptr = match receiver {
        Receiver::Local(id) => b.root(id)?,
        Receiver::Window(args) => b.root_arg(args, 0)?,
    };
    let position = bits(b, position)?;
    let bounds = b.guards().bounds(pc);
    let limit = if bounds != ArrayBounds::InRange {
        let limit = if let ArrayBounds::Exact(n) = bounds {
            b.int(64, i64::from(n))
        } else if let Some(count) = b.bound_length(receiver)? {
            count
        } else {
            length(b, ptr)
        };
        // Comparing the full unsigned index also rejects values outside u32.
        let outside = b.cmp(Comparison::Ge, false, position, limit);
        b.trap_if(outside, pc, JitTrap::ArrayIndexOutOfBounds)?;
        Some(limit)
    } else {
        None
    };
    Ok(CheckedIndex {
        ptr,
        position,
        limit,
    })
}

/// The complete product lives in SSA. A single checked address serves every
/// component. A fixed array has no vacancy bitmap or reference barrier.
pub fn product<B: Memory>(
    b: &mut B,
    pc: usize,
    receiver: u32,
    index: u32,
    layout: &Product,
    transfer: &ProductTransfer,
) -> Result<(), BackendCompileError> {
    let (ids, read) = match transfer {
        ProductTransfer::ReadRoot(dst) => {
            return b.effect_at(
                Recovery::Always,
                effect(pc, Some(index), Transfer::ReadRoot(*dst)),
            );
        }
        ProductTransfer::WriteRoot(src) => {
            return b.effect_at(
                Recovery::Always,
                effect(pc, Some(index), Transfer::WriteRoot(*src)),
            );
        }
        ProductTransfer::Read(ids) => (ids, true),
        ProductTransfer::Write(ids) => (ids, false),
    };
    if !b.direct_heap() {
        return Err(BackendCompileError::unsupported(
            "direct product array storage",
        ));
    }
    let CheckedIndex { ptr, position, .. } =
        checked_index(b, pc, Receiver::Local(receiver), index)?;
    let base = b.address(pc, ptr, heap::PRODUCT_DATA, position, layout.stride());
    if read {
        for (field, &id) in product_fields(layout, ids.len())?.zip(ids) {
            let (ty, value) = load_field(b, base, field, id)?;
            b.define(id, ty, value)?;
        }
        Ok(())
    } else {
        store_product(b, base, layout, ids.len(), |_, i| Ok(ids[i]))
    }
}

/// The installed call has terminal faults, not a fixed-array effect or a miss.
fn buffer_product<B: Memory>(
    b: &mut B,
    pc: usize,
    args: CallArgs,
    index: u32,
    layout: &Product,
    result: Option<ScalarGroup<u32>>,
    poll_exit: impl FnOnce(&mut B, usize) -> Result<(), BackendCompileError>,
) -> Result<(), BackendCompileError> {
    let CheckedIndex {
        ptr,
        position,
        limit,
    } = checked_index(b, pc, Receiver::Window(args), index)?;
    // InRange proves the access, not the offset of the bitmap. Allocation
    // checked both tails against this exact capacity, even at stride zero.
    let capacity = limit.unwrap_or_else(|| length(b, ptr));
    let bitmap = b.address(pc, ptr, heap::PRODUCT_DATA, capacity, layout.stride());
    let byte = bin(b, Bin::Shr { signed: false }, position, 3);
    let addr = b.bin(Bin::Arithmetic(Math::Add), bitmap, byte);
    let old = b.load(
        addr,
        Load {
            area: Area::Elements,
            offset: 0,
            bits: 8,
        },
    );
    let shift = bin(b, Bin::And, position, 7);
    let one = b.int(64, 1);
    let mask = b.bin(Bin::Shl, one, shift);
    let mask = b.resize(mask, 8, false);
    let base = b.address(pc, ptr, heap::PRODUCT_DATA, position, layout.stride());
    if let Some(ids) = result {
        let bit = b.bin(Bin::And, old, mask);
        let zero = b.int(8, 0);
        let empty = b.cmp(Comparison::Eq, false, bit, zero);
        b.trap_if(empty, pc, JitTrap::Trap)?;
        load_product(b, base, layout, ids, |b| poll_exit(b, pc))
    } else {
        let occupied = b.bin(Bin::Or, old, mask);
        // Operand zero supplied the index. The rest are evaluated SSA
        // values, not necessarily consecutive homes or definitions.
        let count = usize::from(args.scalars.count) - 1;
        store_product(b, base, layout, count, |b, i| {
            scalar_arg(args.scalars, b.body(), i as u16 + 1)
        })?;
        b.store(addr, 0, Area::Elements, occupied);
        Ok(())
    }
}

fn product_fields(
    layout: &Product,
    count: usize,
) -> Result<impl Iterator<Item = (usize, ArrayKind)> + '_, BackendCompileError> {
    layout
        .scalar_fields()
        .filter(|fields| fields.len() == count)
        .ok_or_else(|| invalid("invalid scalar product transfer"))
}

fn load_product<B: Memory>(
    b: &mut B,
    base: B::V,
    layout: &Product,
    ids: ScalarGroup<u32>,
    poll_exit: impl FnOnce(&mut B) -> Result<(), BackendCompileError>,
) -> Result<(), BackendCompileError> {
    // Only decoded SSA values cross the poll. A destination may reuse the
    // index home, which still belongs to the original call on failure.
    let fields = product_fields(layout, ids.width())?;
    let mut staged = ids.map(|_| None);
    for ((field, &id), slot) in fields.zip(ids.as_slice()).zip(staged.as_mut_slice()) {
        *slot = Some(load_field(b, base, field, id)?);
    }
    poll_exit(b)?;
    for (&id, slot) in ids.as_slice().iter().zip(staged.as_slice()) {
        let (ty, value) = slot.expect("one decoded field per group component");
        b.define(id, ty, value)?;
    }
    Ok(())
}

fn load_field<B: Memory>(
    b: &mut B,
    base: B::V,
    (offset, kind): (usize, ArrayKind),
    id: u32,
) -> Result<(ValueType, B::V), BackendCompileError> {
    let width = kind.width() as u32 * 8;
    let raw = if width == 0 {
        b.int(1, 0)
    } else {
        b.load(
            base,
            Load {
                area: Area::Elements,
                bits: width,
                offset: i32::try_from(offset).map_err(|_| invalid("product field offset"))?,
            },
        )
    };
    decode(b, id, raw, kind.signed())
}

fn store_product<B: Memory>(
    b: &mut B,
    base: B::V,
    layout: &Product,
    count: usize,
    source: impl Fn(&B, usize) -> Result<u32, BackendCompileError>,
) -> Result<(), BackendCompileError> {
    let fields = product_fields(layout, count)?;
    // Prepare target values before the first store. Only the caller owns
    // publication, and nothing in the commit sequence can transfer control.
    let mut stores = Vec::with_capacity(count);
    for (i, (offset, kind)) in fields.enumerate() {
        let width = kind.width() as u32 * 8;
        if width != 0 {
            let offset = i32::try_from(offset).map_err(|_| invalid("product field offset"))?;
            let value = b.read_bits(source(b, i)?)?.1;
            stores.push((offset, b.resize(value, width, false)));
        }
    }
    for (offset, raw) in stores {
        b.store(base, offset, Area::Elements, raw);
    }
    Ok(())
}

// Both backends have already admitted and committed the exact destination.
// A second store to a queued array can touch a different card. No child
// dereference is needed, including for an inline enum or a literal.
fn barrier<B: Memory>(b: &mut B, parent: B::V, position: Option<B::V>) {
    let flags = b.load(
        parent,
        Load {
            area: Area::Header,
            offset: heap::FLAGS as i32,
            bits: 8,
        },
    );
    let zero = b.int(8, 0);
    let test = |b: &mut B, flag: u8, op| {
        let mask = b.int(8, i64::from(flag));
        let bit = b.bin(Bin::And, flags, mask);
        b.cmp(op, false, bit, zero)
    };
    let needs_work = test(b, heap::BARRIER, Comparison::NotEq);
    let Some(position) = position else {
        b.when(needs_work, true, |b| b.remember(parent));
        return;
    };
    b.when(needs_work, false, |b| {
        // Only the physical header determines card membership and base,
        // even when a bound describes a shorter logical view.
        let count = length(b, parent);
        let minimum = b.int(64, 1 << heap::CARD_SHIFT);
        let carded = b.cmp(Comparison::Ge, false, count, minimum);
        b.when(carded, false, |b| {
            let shift = b.target().pointer_bytes().ilog2();
            let bytes = bin(b, Bin::Shl, count, i64::from(shift));
            let data = add(b, parent, i64::from(heap::HEADER));
            let tail = b.bin(Bin::Arithmetic(Math::Add), data, bytes);
            let card = bin(
                b,
                Bin::Shr { signed: false },
                position,
                i64::from(heap::CARD_SHIFT),
            );
            let byte = b.bin(Bin::Arithmetic(Math::Add), tail, card);
            let one = b.int(8, 1);
            b.store(byte, 0, Area::Header, one);
        });
        let first = test(b, heap::REMEMBERED, Comparison::Eq);
        b.when(first, true, |b| b.remember(parent));
    });
}

fn indexed<B: Memory>(b: &mut B, access: Index<B::V>) -> Result<(), BackendCompileError> {
    let Index {
        pc,
        receiver,
        position,
        kind,
        packed,
        action,
    } = access;
    let access = checked_index(b, pc, receiver, position)?;
    let CheckedIndex { ptr, position, .. } = access;
    // The full-width comparison also guards zero-size accesses.
    if kind == ArrayKind::Unit {
        if let Move::Read(JitSlot::Scalar(dst)) = action {
            let zero = b.int(1, 0);
            write(b, dst, zero, false)?;
        }
        return Ok(());
    }
    let stride = if kind == ArrayKind::Ref {
        b.target().pointer_bytes() as usize
    } else {
        kind.width()
    };
    let base = b.address(pc, ptr, heap::HEADER, position, stride);
    let area = if kind == ArrayKind::Ref {
        Area::Roots
    } else {
        Area::Elements
    };
    let width = stride as u32 * 8;
    let vacant = matches!(receiver, Receiver::Window(_));
    match action {
        Move::WriteWide { tag, payload } => store_wide(b, base, 0, tag, payload),
        Move::Write(value) => {
            let word = if let Some(layout) = packed {
                enumeration::pack(b, layout, value)
            } else {
                value
            };
            let raw = b.resize(word, width, false);
            b.store(base, 0, area, raw);
            if kind == ArrayKind::Ref {
                barrier(b, ptr, Some(position));
            }
        }
        Move::Read(JitSlot::Group(ScalarGroup::Two([tag, payload]), None)) => {
            let raw = b.load(
                base,
                Load {
                    area: Area::Unaligned,
                    bits: 64,
                    offset: 0,
                },
            );
            let code = b.load(
                base,
                Load {
                    area,
                    bits: 8,
                    offset: 8,
                },
            );
            let code = b.resize(code, 64, false);
            if vacant {
                let empty = cmp(b, Comparison::Eq, code, 0);
                b.trap_if(empty, pc, JitTrap::Trap)?;
            }
            let ordinal = add(b, code, -1);
            write(b, tag, ordinal, false)?;
            write(b, payload, raw, false)?;
        }
        Move::Read(JitSlot::Scalar(dst)) => {
            let raw = b.load(
                base,
                Load {
                    area,
                    bits: width,
                    offset: 0,
                },
            );
            write(b, dst, raw, kind.signed())?;
        }
        Move::Read(JitSlot::Root(dst)) => {
            let raw = b.load(
                base,
                Load {
                    area,
                    bits: width,
                    offset: 0,
                },
            );
            let code = b.resize(raw, 64, false);
            if vacant {
                let empty = cmp(b, Comparison::Eq, code, 0);
                b.trap_if(empty, pc, JitTrap::Trap)?;
            }
            let word = if let Some(layout) = packed {
                enumeration::unpack(b, layout, code)
            } else {
                code
            };
            b.set_root(dst, word)?;
        }
        Move::Read(_) => return Err(invalid("invalid indexed load")),
    }
    Ok(())
}
