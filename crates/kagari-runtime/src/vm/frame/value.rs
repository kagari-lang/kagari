//! Complete values at a frame transfer. These small snapshots are not GC
//! roots. Keep the supplying frame, staged area or registered owner alive
//! until the whole destination has been written.
use crate::{
    heap::{GcHeap, GcSlot},
    vm::{Fault, scratch::Registers},
};
use kagari_bytecode::verify::frame::Home;
use kagari_exec::{
    abi::representation::valid_scalar_bits,
    layout::frame::{Case, Layout, Offset, Part, WORDS, Width},
};

#[derive(Clone, Copy)]
pub(in crate::vm) struct Value {
    pub(in crate::vm) roots: [GcSlot; WORDS],
    pub(in crate::vm) scalars: [u64; WORDS],
}

impl Value {
    pub(in crate::vm) const EMPTY: Self = Self {
        roots: [GcSlot::NULL; WORDS],
        scalars: [0; WORDS],
    };

    #[inline]
    pub(in crate::vm) fn load(
        start: Offset,
        width: Width,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Self {
        let mut value = Self::EMPTY;
        let end = start.plus(width);
        value.roots[..usize::from(width.roots)].copy_from_slice(&refs[start.roots..end.roots]);
        value.scalars[..usize::from(width.scalars)]
            .copy_from_slice(&scalars[start.scalars..end.scalars]);
        value
    }

    #[inline]
    pub(in crate::vm) fn store(self, start: Offset, width: Width, to: &mut Registers<'_>) {
        let end = start.plus(width);
        to.refs[start.roots..end.roots].copy_from_slice(&self.roots[..usize::from(width.roots)]);
        to.scalars[start.scalars..end.scalars]
            .copy_from_slice(&self.scalars[..usize::from(width.scalars)]);
    }

    pub(super) fn field(&self, first: Width, width: Width) -> Self {
        Self::load(
            Offset::default().plus(first),
            width,
            &self.roots,
            &self.scalars,
        )
    }

    pub(super) fn insert(&mut self, first: Width, width: Width, value: Self) {
        value.store(
            Offset::default().plus(first),
            width,
            &mut Registers {
                refs: &mut self.roots,
                scalars: &mut self.scalars,
            },
        );
    }

    /// Keep the old home intact through every fallible read. A simple
    /// tail can then move straight from the rooted owner to both banks.
    pub(super) fn unpack_into(
        heap: &GcHeap,
        home: &Home,
        root: GcSlot,
        to: &mut Registers<'_>,
    ) -> Result<(), Fault> {
        let mut inline = 0;
        let tail = Tail::read(heap, &home.layout, root, &mut inline)?;
        if let Some(first) = tail.case.copy_at {
            let dst = to.prepare_copy(home, tail.tag, first, tail.case.tail);
            let end = dst.plus(tail.case.tail);
            to.refs[dst.roots..end.roots].copy_from_slice(tail.roots);
            to.scalars[dst.scalars..end.scalars].copy_from_slice(tail.scalars);
        } else {
            let value = tail.gather(heap, &home.layout)?;
            value.store(home.start, home.layout.width, to);
        }
        Ok(())
    }

    fn selected(self, layout: &Layout) -> Result<(u16, &Case), Fault> {
        let tag = if layout.tagged() {
            u16::try_from(self.scalars[0]).map_err(|_| Fault::InvalidAggregateLayout)?
        } else {
            0
        };
        Ok((tag, layout.case(tag).ok_or(Fault::InvalidAggregateLayout)?))
    }

    /// Count the complete materialization before the first allocation.
    /// Allocation itself never collects, including nested tail allocation.
    pub(super) fn charge(self, heap: &GcHeap, layout: &Layout) -> Result<usize, Fault> {
        let (_, case) = self.selected(layout)?;
        if layout.tagged() && case.fields.is_empty() && usize::BITS == 64 {
            return Ok(0);
        }
        let mut bytes =
            heap.upcoming_tail_bytes(usize::from(case.tail.roots), usize::from(case.tail.scalars))?;
        for field in &case.fields {
            if let Part::Value(child) = &field.part {
                bytes = bytes
                    .checked_add(self.field(field.first, child.width).charge(heap, child)?)
                    .ok_or(Fault::InvalidAggregateLayout)?;
            }
        }
        Ok(bytes)
    }

    /// The outer owner remains rooted until the result reaches its new
    /// owner. Do not insert a poll between recursive allocations.
    pub(in crate::vm) fn pack(
        self,
        heap: &mut GcHeap,
        layout: &Layout,
        epoch: u64,
    ) -> Result<GcSlot, Fault> {
        let (tag, case) = self.selected(layout)?;
        if layout.tagged()
            && case.fields.is_empty()
            && let Some(immediate) = GcSlot::inline_enum(tag, None)
        {
            return Ok(immediate);
        }
        let mut tail = Self::EMPTY;
        for field in &case.fields {
            let r = usize::from(field.tail.roots);
            match &field.part {
                Part::Scalar(_) => {
                    tail.scalars[usize::from(field.tail.scalars)] =
                        self.scalars[usize::from(field.first.scalars)];
                }
                Part::Root => {
                    let value = self.roots[usize::from(field.first.roots)];
                    if value.is_null() {
                        return Err(Fault::InvalidAggregateLayout);
                    }
                    tail.roots[r] = value;
                }
                Part::Value(child) => {
                    tail.roots[r] = self
                        .field(field.first, child.width)
                        .pack(heap, child, epoch)?;
                }
            }
        }
        let refs = &tail.roots[..usize::from(case.tail.roots)];
        let scalars = &tail.scalars[..usize::from(case.tail.scalars)];
        // SAFETY: original edges are live in the supplying bank or debugger
        // root. No collection has intervened since producing any child.
        Ok(unsafe {
            if layout.tagged() {
                heap.alloc(tag, refs, scalars)
            } else if layout.product() {
                heap.alloc_struct(epoch, refs, scalars)
            } else {
                heap.alloc_tuple(refs, scalars)
            }
        }?)
    }
}

/// A borrowed, validated outer tail. Its owner stays rooted while
/// nested children are checked and gathered into an unpublished value.
struct Tail<'a> {
    tag: u16,
    case: &'a Case,
    roots: &'a [GcSlot],
    scalars: &'a [u64],
}

impl<'a> Tail<'a> {
    fn read(
        heap: &'a GcHeap,
        layout: &'a Layout,
        root: GcSlot,
        inline: &'a mut u64,
    ) -> Result<Self, Fault> {
        // SAFETY: the input stays live in its owner throughout these
        // non-collecting reads, including every recursive descent.
        let (tag, roots, scalars) = unsafe {
            let (tag, refs) = if layout.tagged() {
                (heap.layout_tag(root)?, heap.refs(root)?)
            } else if layout.product() {
                heap.struct_tag(root).ok_or(Fault::InvalidAggregateLayout)?;
                (0, heap.refs(root)?)
            } else {
                (
                    0,
                    heap.tuple_refs(root).ok_or(Fault::InvalidAggregateLayout)?,
                )
            };
            (tag, refs, heap.value_scalars(root, inline)?)
        };
        let Some(case) = layout.case(tag) else {
            return Err(Fault::InvalidAggregateLayout);
        };
        if roots.len() != usize::from(case.tail.roots)
            || scalars.len() != usize::from(case.tail.scalars)
        {
            return Err(Fault::InvalidAggregateLayout);
        }
        for field in &case.fields {
            let valid = match &field.part {
                Part::Root => !roots[usize::from(field.tail.roots)].is_null(),
                Part::Scalar(ty) => {
                    valid_scalar_bits(*ty, scalars[usize::from(field.tail.scalars)])
                }
                Part::Value(_) => true,
            };
            if !valid {
                return Err(Fault::InvalidAggregateLayout);
            }
        }
        Ok(Self {
            tag,
            case,
            roots,
            scalars,
        })
    }

    fn gather(self, heap: &GcHeap, layout: &Layout) -> Result<Value, Fault> {
        let mut value = Value::EMPTY;
        if layout.tagged() {
            value.scalars[0] = u64::from(self.tag);
        }
        for field in &self.case.fields {
            let index = usize::from(field.tail.roots);
            match &field.part {
                Part::Root => value.roots[usize::from(field.first.roots)] = self.roots[index],
                Part::Scalar(_) => {
                    value.scalars[usize::from(field.first.scalars)] =
                        self.scalars[usize::from(field.tail.scalars)];
                }
                Part::Value(child) => {
                    let mut inline = 0;
                    let nested = Tail::read(heap, child, self.roots[index], &mut inline)?;
                    value.insert(field.first, child.width, nested.gather(heap, child)?);
                }
            }
        }
        Ok(value)
    }
}
