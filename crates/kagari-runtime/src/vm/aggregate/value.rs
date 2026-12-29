//! Transient carriers preserve the distinction between a vacant reference
//! component and a group with no reference bank. A copied slot is never a root.
//! The original frame or outgoing window remains live until the last store.

use kagari_exec::{
    abi::representation::valid_scalar_bits,
    layout::transport::{GroupLayout, ScalarGroup, WideEnum},
};

use crate::{
    heap::GcSlot,
    vm::{Execution, Fault},
};

/// Validated components at a heap or machine boundary. A managed
/// transfer uses a temporary Compact cell in the VM frame.
#[derive(Clone, Copy)]
pub(in crate::vm) struct Components {
    pub(in crate::vm) words: ScalarGroup<u64>,
    pub(in crate::vm) root: Option<GcSlot>,
}

impl Components {
    pub(in crate::vm) fn pair(words: [u64; 2]) -> Self {
        Self {
            words: ScalarGroup::Two(words),
            root: None,
        }
    }

    pub(in crate::vm) fn read(
        shape: GroupLayout,
        scalars: &[u64],
        root: impl FnOnce() -> GcSlot,
    ) -> Option<Self> {
        let root = shape.has_root().then(root);
        let words = match shape.types() {
            ScalarGroup::One(_) => ScalarGroup::One(*scalars.first_chunk()?),
            ScalarGroup::Two(_) => ScalarGroup::Two(*scalars.first_chunk()?),
            ScalarGroup::Three(_) => ScalarGroup::Three(*scalars.first_chunk()?),
        };
        let valid = match (shape, words, root) {
            (GroupLayout::Enum(layout), ScalarGroup::Two(pair), None) => layout.valid(pair),
            (
                GroupLayout::ProductEnum {
                    product_tag,
                    scalar,
                },
                ScalarGroup::Two([tag, bits]),
                None,
            ) => {
                if tag == u64::from(product_tag) {
                    valid_scalar_bits(scalar, bits)
                } else {
                    tag <= 1 && bits == 0
                }
            }
            (
                GroupLayout::Nested { outer, inner },
                ScalarGroup::Three([tag, child, bits]),
                None,
            ) => match outer.nested_width(tag)? {
                0 => child == 0 && bits == 0,
                1 => child == 0,
                2 => inner.valid([child, bits]),
                _ => false,
            },
            (GroupLayout::Tuple(types) | GroupLayout::Product(types), _, None) => types
                .as_slice()
                .iter()
                .zip(words.as_slice())
                .all(|(&ty, &bits)| valid_scalar_bits(ty, bits)),
            (GroupLayout::RootTuple { scalar, .. }, ScalarGroup::One([word]), Some(root)) => {
                !root.is_inline() && !root.is_null() && valid_scalar_bits(scalar, word)
            }
            (
                GroupLayout::RootEnum { scalar, root_tag },
                ScalarGroup::Two([tag, bits]),
                Some(root),
            ) => {
                if tag == u64::from(root_tag) {
                    !root.is_null() && !root.is_inline() && bits == 0
                } else {
                    tag <= 1 && root.is_null() && valid_scalar_bits(scalar, bits)
                }
            }
            _ => false,
        };
        valid.then_some(Self { words, root })
    }
}

impl Execution<'_> {
    pub(in crate::vm) fn materialize(
        &mut self,
        shape: GroupLayout,
        words: Components,
    ) -> Result<GcSlot, Fault> {
        // Both a returning frame and an adapted argument supplied a
        // complete, checked value. Validate the destination layout too.
        if shape.width() != words.words.width() || shape.has_root() != words.root.is_some() {
            return Err(Fault::InvalidAggregateLayout);
        }
        match (shape, words.words, words.root) {
            (GroupLayout::Enum(layout), ScalarGroup::Two([tag, bits]), None) => {
                let tag = u16::try_from(tag).map_err(|_| Fault::InvalidAggregateLayout)?;
                self.enum_leaf(tag, layout.has_payload(tag).then_some(bits), false)
            }
            (
                GroupLayout::Nested { outer, inner },
                ScalarGroup::Three([tag, child, bits]),
                None,
            ) => {
                let tag = u16::try_from(tag).map_err(|_| Fault::InvalidAggregateLayout)?;
                match outer.nested_width(u64::from(tag)) {
                    Some(0) => self.enum_leaf(tag, None, false),
                    Some(1) => self.enum_leaf(tag, Some(bits), false),
                    Some(2) => {
                        let child =
                            u16::try_from(child).map_err(|_| Fault::InvalidAggregateLayout)?;
                        self.wrapped_enum_leaf(tag, child, inner.has_payload(child).then_some(bits))
                    }
                    _ => Err(Fault::InvalidAggregateLayout),
                }
            }
            (GroupLayout::ProductEnum { product_tag, .. }, ScalarGroup::Two([tag, bits]), None) => {
                let tag = u16::try_from(tag).map_err(|_| Fault::InvalidAggregateLayout)?;
                if tag != product_tag {
                    return self.enum_leaf(tag, None, false);
                }
                // Admit the entire tree before allocating either object, as
                // for VM frame packing. The fresh child needs no intervening poll.
                let charge = self
                    .heap
                    .upcoming_tail_bytes(0, 1)?
                    .checked_add(self.heap.upcoming_tail_bytes(1, 0)?)
                    .ok_or(Fault::InvalidAggregateLayout)?;
                let epoch = self.native_descriptors().epoch();
                // SAFETY: the supplying frame is published. The child has no
                // edges and no collection can occur before the wrapper owns it.
                unsafe {
                    self.poll_heap(charge)?;
                    let child = self.heap.alloc_struct(epoch, &[], &[bits])?;
                    Ok(self.heap.alloc_edge(tag, child)?)
                }
            }
            (GroupLayout::RootTuple { .. }, ScalarGroup::One(scalars), Some(root)) => {
                self.poll_tail([1, 1])?;
                // SAFETY: the original argument, captured field or returning
                // frame still protects this edge through the allocation.
                Ok(unsafe { self.heap.alloc_tuple(&[root], &scalars) }?)
            }
            (GroupLayout::RootEnum { root_tag, .. }, ScalarGroup::Two([tag, bits]), Some(root)) => {
                let tag = u16::try_from(tag).map_err(|_| Fault::InvalidAggregateLayout)?;
                if tag != root_tag {
                    return self.enum_leaf(tag, Some(bits), false);
                }
                self.poll_tail([1, 0])?;
                // SAFETY: the checked struct component is protected by its
                // original bank. No collection intervenes before publication.
                Ok(unsafe { self.heap.alloc_edge(tag, root) }?)
            }
            (GroupLayout::Product(_), _, None) => {
                self.poll_tail([0, words.words.width()])?;
                let epoch = self.native_descriptors().epoch();
                // SAFETY: the selected supplier owns the nominal layout and
                // this carrier contains only checked scalar fields.
                Ok(unsafe { self.heap.alloc_struct(epoch, &[], words.words.as_slice()) }?)
            }
            (GroupLayout::Tuple(_), _, None) => self.scalar_tuple(words.words.as_slice()),
            _ => Err(Fault::InvalidAggregateLayout),
        }
    }

    pub(in crate::vm) fn scalar_tuple(&mut self, words: &[u64]) -> Result<GcSlot, Fault> {
        self.poll_tail([0, words.len()])?;
        // SAFETY: every member is scalar, with no managed edges.
        Ok(unsafe { self.heap.alloc_tuple(&[], words) }?)
    }

    pub(in crate::vm) fn components(
        &self,
        shape: GroupLayout,
        value: GcSlot,
    ) -> Result<Components, Fault> {
        let invalid = Fault::InvalidAggregateLayout;
        let words = match shape {
            GroupLayout::Enum(layout) => ScalarGroup::Two(self.split_wide(layout, value)?),
            GroupLayout::ProductEnum { product_tag, .. } => {
                let mut inline = None;
                // SAFETY: the supplying bank keeps the complete tree live.
                let (tag, edges, fields) = unsafe { self.heap.enum_tail(value, &mut inline)? }
                    .ok_or(Fault::InvalidAggregateLayout)?;
                let bits = match (tag == product_tag, edges, fields) {
                    (true, [child], []) => {
                        // SAFETY: the wrapper retains this one-word value struct.
                        let Some(([], [bits])) = (unsafe { self.heap.fields(*child, None) }) else {
                            return Err(invalid);
                        };
                        *bits
                    }
                    (false, [], []) => 0,
                    _ => return Err(invalid),
                };
                ScalarGroup::Two([u64::from(tag), bits])
            }
            GroupLayout::Nested { outer, inner } => {
                let mut inline = None;
                // SAFETY: the argument window or returning frame roots the
                // wrapper and its child throughout these non-collecting reads.
                let (tag, edges, fields) = unsafe { self.heap.enum_tail(value, &mut inline)? }
                    .ok_or(Fault::InvalidAggregateLayout)?;
                let [child, bits] = match (outer.nested_width(u64::from(tag)), edges, fields) {
                    (Some(0), [], []) => [0, 0],
                    (Some(1), [], [bits]) => [0, *bits],
                    (Some(2), [edge], []) => self.split_wide(inner, *edge)?,
                    _ => return Err(invalid),
                };
                ScalarGroup::Three([u64::from(tag), child, bits])
            }
            GroupLayout::RootEnum { root_tag, .. } => {
                // SAFETY: the checked wrapper is live in the staged window
                // or returning frame. Neither alternative is immediate.
                let (tag, edges, fields) = unsafe { self.heap.boxed_enum_tail(value)? }
                    .ok_or(Fault::InvalidAggregateLayout)?;
                let (bits, root) = match (tag == root_tag, edges, fields) {
                    (true, [edge], []) => (0, *edge),
                    (false, [], [bits]) => (*bits, GcSlot::NULL),
                    _ => return Err(invalid),
                };
                return Components::read(shape, &[u64::from(tag), bits], || root).ok_or(invalid);
            }
            GroupLayout::Product(_) => {
                // SAFETY: the supplying bank keeps the value struct live
                // until its complete scalar tail has been validated.
                let fields = unsafe {
                    self.heap
                        .struct_tag(value)
                        .ok_or(Fault::InvalidAggregateLayout)?;
                    if !self.heap.refs(value)?.is_empty() {
                        return Err(invalid);
                    }
                    self.heap.scalars(value)?
                };
                if fields.len() != shape.width() {
                    return Err(invalid);
                }
                return Components::read(shape, fields, || GcSlot::NULL).ok_or(invalid);
            }
            GroupLayout::Tuple(_) | GroupLayout::RootTuple { .. } => {
                // SAFETY: the managed argument or returning frame keeps the
                // tuple live through both reads. No collection intervenes.
                let (edges, fields) = unsafe {
                    (
                        self.heap
                            .tuple_refs(value)
                            .ok_or(Fault::InvalidAggregateLayout)?,
                        self.heap.scalars(value)?,
                    )
                };
                if edges.len() != usize::from(shape.has_root()) || fields.len() != shape.width() {
                    return Err(invalid);
                }
                return Components::read(shape, fields, || edges[0]).ok_or(invalid);
            }
        };
        Components::read(shape, words.as_slice(), || GcSlot::NULL).ok_or(invalid)
    }

    fn split_wide(&self, layout: WideEnum, value: GcSlot) -> Result<[u64; 2], Fault> {
        let mut inline = None;
        // SAFETY: the verified argument or return value keeps this leaf
        // live, directly or via the shared outer variant's single edge.
        let (tag, edges, fields) = unsafe { self.heap.enum_tail(value, &mut inline)? }
            .ok_or(Fault::InvalidAggregateLayout)?;
        if !edges.is_empty() || fields.len() != usize::from(layout.has_payload(tag)) {
            return Err(Fault::InvalidAggregateLayout);
        }
        Ok([u64::from(tag), fields.first().copied().unwrap_or(0)])
    }
}
