mod wide;

use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    verify::layout::StoredField,
    word::{
        Opcode,
        read::{Dispatch, PreparedInstruction},
    },
};
use kagari_exec::abi::representation::SlotBank;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use thiserror::Error;

use crate::{
    code::{
        PreparedFunc,
        aggregate::{AggregateSite, DIRECT_PAYLOAD, FieldTag, NESTED_PAYLOAD, field_operand},
        reflection::{FieldSelection, ReflectedStruct},
    },
    heap::{GcError, GcHeap, GcSlot},
};

use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, Returned, TypedRoot, Value, Vm,
    scratch::Registers, valid_scalar,
};

/// A checked reflection failure; actor, bounds and cancellation errors retain
/// their ordinary execution diagnostics.
#[derive(Debug, Error)]
pub enum ReflectionAccessError {
    #[error(transparent)]
    Fault(#[from] ExecutionError),

    #[error("no declared public field with that name")]
    Missing,

    #[error("value does not have the requested exact type")]
    Type,

    #[error("value is not an array or tuple")]
    NotIndexed,

    #[error("target is read-only")]
    ReadOnly,

    #[error("field binding belongs to another struct allocation generation")]
    Generation,
}

impl From<Fault> for ReflectionAccessError {
    fn from(fault: Fault) -> Self {
        Self::Fault(fault.into())
    }
}

impl Vm {
    pub(crate) fn owns_struct_layout(&self, layout: &ReflectedStruct) -> bool {
        layout.lineage() == self.active.code.lineage_id()
    }

    pub(crate) fn check_struct_root(
        &self,
        layout: &ReflectedStruct,
        root: &TypedRoot,
    ) -> Result<(), Fault> {
        self.struct_slot(layout, root).map(|_| ())
    }

    pub(crate) fn struct_generation(
        &self,
        layout: &ReflectedStruct,
        root: &TypedRoot,
    ) -> Result<u64, Fault> {
        let slot = self.struct_slot(layout, root)?;
        // SAFETY: struct_slot checked the exact type and live actor root.
        Ok(unsafe { self.heap.structure_generation(slot) }?)
    }

    fn struct_slot(&self, layout: &ReflectedStruct, root: &TypedRoot) -> Result<GcSlot, Fault> {
        if !self.owns_struct_layout(layout) || root.ty() != layout.ty() {
            return Err(Fault::InvalidAggregateLayout);
        }
        Ok(self.heap.root_slot(root.root())?)
    }

    pub(crate) fn reflect_get_field(
        &mut self,
        layout: &ReflectedStruct,
        root: &TypedRoot,
        selection: FieldSelection<'_>,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Value, ReflectionAccessError> {
        self.read_public_field(
            layout,
            root,
            selection,
            |actual| check_reflection_type(actual, ty),
            cancel,
        )
    }

    pub(crate) fn reflect_indexed_field(
        &mut self,
        layout: &ReflectedStruct,
        root: &TypedRoot,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<TypedRoot, ReflectionAccessError> {
        let value = self.read_public_field(
            layout,
            root,
            FieldSelection::Name(name),
            |ty| match ty.kind() {
                TyKind::Array(_) | TyKind::Tuple(_) => Ok(()),
                _ => Err(ReflectionAccessError::NotIndexed),
            },
            cancel,
        )?;
        match value {
            Value::Ref(root) => Ok(root),
            _ => Err(Fault::InvalidAggregateLayout.into()),
        }
    }

    fn read_public_field(
        &mut self,
        layout: &ReflectedStruct,
        root: &TypedRoot,
        selection: FieldSelection<'_>,
        check: impl FnOnce(&Ty) -> Result<(), ReflectionAccessError>,
        cancel: &CancellationToken,
    ) -> Result<Value, ReflectionAccessError> {
        let receiver = self.struct_slot(layout, root)?;
        let field = layout
            .field(selection)
            .ok_or(ReflectionAccessError::Missing)?;
        check(&field.ty)?;
        cancel.check().map_err(|_| Fault::Cancelled)?;
        match field.storage {
            StoredField::Bank(bank, offset) => {
                // SAFETY: the typed receiver roots this exact public field.
                unsafe {
                    let value = read_field(&self.heap, receiver, FieldTag::Struct, bank, offset)?;
                    self.reflect_value(&field.ty, value, cancel)
                }
            }
            StoredField::Wide { offset, layout } => {
                self.with_execution([0, 0], cancel, |execution| {
                    // SAFETY: the receiver is externally rooted and this exact
                    // public field occupies a complete scalar pair.
                    let slot = unsafe { execution.box_wide_field(receiver, offset, layout) }?;
                    execution.check_cancel()?;
                    // SAFETY: the scalar leaf has no edges. Register it before
                    // any collection can intervene.
                    let root = unsafe { execution.heap.root(slot) }.map_err(Fault::from)?;
                    Ok(Value::Ref(TypedRoot {
                        ty: field.ty.clone(),
                        root,
                    }))
                })
            }
        }
    }

    pub(crate) fn reflect_set_field(
        &mut self,
        layout: &ReflectedStruct,
        root: &TypedRoot,
        selection: FieldSelection<'_>,
        (ty, value): (&Ty, Argument<'_>),
        cancel: &CancellationToken,
    ) -> Result<(), ReflectionAccessError> {
        let receiver = self.struct_slot(layout, root)?;
        let field = layout
            .field(selection)
            .ok_or(ReflectionAccessError::Missing)?;
        check_reflection_type(&field.ty, ty)?;
        if !field.mutable {
            return Err(ReflectionAccessError::ReadOnly);
        }
        cancel.check().map_err(|_| Fault::Cancelled)?;
        let value = self.reflect_argument(ty, value)?;
        self.with_execution([0, 0], cancel, |execution| {
            execution.check_reflected_store(value)?;
            // SAFETY: both operands remain rooted and the field proof checks
            // the exact public var. Every store validates before committing.
            unsafe {
                match field.storage {
                    StoredField::Bank(_, offset) => {
                        execution.store_struct_field(receiver, offset, value)?
                    }
                    StoredField::Wide { offset, layout } => {
                        let Returned::Ref(slot) = value else {
                            return Err(ReflectionAccessError::Type);
                        };
                        execution.store_wide_field(receiver, offset, layout, slot)?
                    }
                }
            }
            Ok(())
        })
    }

    pub(super) fn reflect_argument(
        &self,
        ty: &Ty,
        value: Argument<'_>,
    ) -> Result<Returned, ReflectionAccessError> {
        match (SlotBank::for_value(ty), value) {
            (SlotBank::Scalar, Argument::Unit) if is_unit(ty) => Ok(Returned::Scalar(0)),
            (SlotBank::Scalar, Argument::Scalar(bits)) if valid_scalar(ty, bits) => {
                Ok(Returned::Scalar(bits))
            }
            (SlotBank::Ref, Argument::Ref(root)) if root.ty() == ty => Ok(Returned::Ref(
                self.heap.root_slot(root.root()).map_err(Fault::from)?,
            )),
            _ => Err(ReflectionAccessError::Type),
        }
    }

    /// The value must have the exact type given here; a reference must stay live
    /// in this heap (or be a leased literal) until the new root is registered.
    pub(super) unsafe fn reflect_value(
        &mut self,
        ty: &Ty,
        value: Returned,
        cancel: &CancellationToken,
    ) -> Result<Value, ReflectionAccessError> {
        match value {
            Returned::Scalar(0) if is_unit(ty) => Ok(Value::Unit),
            Returned::Scalar(bits) if valid_scalar(ty, bits) => Ok(Value::Scalar(bits)),
            Returned::Ref(slot) if SlotBank::for_value(ty) == SlotBank::Ref => {
                self.with_execution([0, 0], cancel, |execution| {
                    execution.check_parkable(slice::from_ref(&slot), false)?;
                    execution.check_cancel()?;
                    // SAFETY: retention checking cannot collect or run script.
                    let root = unsafe { execution.heap.root(slot) }.map_err(Fault::from)?;
                    Ok(Value::Ref(TypedRoot {
                        ty: ty.clone(),
                        root,
                    }))
                })
            }
            _ => Err(Fault::InvalidAggregateLayout.into()),
        }
    }
}

pub(super) fn check_reflection_type(
    actual: &Ty,
    expected: &Ty,
) -> Result<(), ReflectionAccessError> {
    if actual != expected {
        return Err(ReflectionAccessError::Type);
    }
    Ok(())
}

fn is_unit(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit))
}

pub(super) enum TailAllocation {
    Ordinary(u16),
    Struct(u64),
    Tuple,
}

impl Execution<'_> {
    pub(super) fn enum_leaf(
        &mut self,
        tag: u16,
        payload: Option<u64>,
        inline_payloads: bool,
    ) -> Result<GcSlot, Fault> {
        if usize::BITS == 64 && (payload.is_none() || inline_payloads) {
            return GcSlot::inline_enum(tag, payload).ok_or(Fault::InvalidAggregateLayout);
        }
        self.poll_tail([0, payload.as_slice().len()])?;
        Ok(self.heap.alloc_leaf(tag, payload.as_slice())?)
    }

    /// Box a fresh scalar or fieldless enum as the sole edge of another
    /// variant. No Host handle or borrowed edge can enter this path.
    pub(super) fn wrapped_enum_leaf(
        &mut self,
        outer: u16,
        tag: u16,
        payload: Option<u64>,
    ) -> Result<GcSlot, Fault> {
        self.with_temp_roots(|execution| {
            let value = if payload.is_none()
                && let Some(value) = GcSlot::inline_enum(tag, None)
            {
                value
            } else {
                let root = execution.heap.scoped_reserve(1)?;
                let value = execution.enum_leaf(tag, payload, false)?;
                // SAFETY: protect the freshly allocated leaf before the
                // wrapper's heap poll. No collection intervenes.
                unsafe { execution.heap.scoped_set(root, value) };
                value
            };
            execution.poll_tail([1, 0])?;
            // SAFETY: the inner value is inline or rooted for this allocation.
            // No GC occurs before the caller publishes the returned wrapper.
            Ok(unsafe { execution.heap.alloc_edge(outer, value) }?)
        })
    }

    pub(super) fn poll_tail(&mut self, [refs, scalars]: [usize; 2]) -> Result<(), Fault> {
        let upcoming = self.heap.upcoming_tail_bytes(refs, scalars)?;
        // SAFETY: the entire outgoing window is still rooted until publication.
        unsafe { self.poll_heap(upcoming) }
    }

    pub(super) fn construct_tail(
        &mut self,
        frame: CallFrame,
        bases: [u32; 2],
        allocation: TailAllocation,
        counts: [usize; 2],
    ) -> Result<GcSlot, Fault> {
        self.poll_tail(counts)?;
        let [refs, scalars] = counts;
        let ref_start = frame.ref_base as usize + bases[0] as usize;
        let scalar_start = frame.scalar_base as usize + bases[1] as usize;
        let refs = &self.scratch.refs[ref_start..ref_start + refs];
        let scalars = &self.scratch.scalars[scalar_start..scalar_start + scalars];
        if !matches!(allocation, TailAllocation::Tuple) {
            self.reject_host_storage(refs)?;
        }
        // SAFETY: staging holds verified live edges. No collection intervenes
        // between allocation and publication in the caller's root window.
        Ok(unsafe {
            match allocation {
                TailAllocation::Ordinary(tag) => self.heap.alloc(tag, refs, scalars),
                TailAllocation::Struct(epoch) => self.heap.alloc_struct(epoch, refs, scalars),
                TailAllocation::Tuple => self.heap.alloc_tuple(refs, scalars),
            }
        }?)
    }

    pub(super) fn publish_tail(&mut self, frame: CallFrame, dst: u32, object: GcSlot) {
        let base = frame.ref_base as usize;
        let outgoing = base + self.body(frame).local_refs;
        publish_tail(
            &mut self.scratch.refs,
            outgoing,
            base + dst as usize,
            object,
        );
    }

    pub(super) fn read_aggregate(
        &mut self,
        [ref_base, scalar_base]: [usize; 2],
        instruction: &PreparedInstruction,
    ) -> Result<(), Fault> {
        let dst = instruction.b() as usize;
        let receiver = self.scratch.refs[ref_base + instruction.a() as usize];
        let site = match instruction.opcode() {
            Opcode::EnumTag | Opcode::TestEnumVariant => AggregateSite::tag(instruction),
            _ => AggregateSite::field(instruction),
        };
        // SAFETY: the verifier checks a live exact-type receiver bank slot;
        // checked ingress, moves, construction and tracing preserve ownership.
        // No safepoint separates the tag check, tail load, and result write.
        match site {
            AggregateSite::Field { tag, bank, offset } => {
                match unsafe { read_field(self.heap, receiver, tag, bank, offset) }? {
                    Returned::Ref(value) => self.scratch.refs[ref_base + dst] = value,
                    Returned::Scalar(value) => self.scratch.scalars[scalar_base + dst] = value,
                    Returned::Group(_) => return Err(Fault::InvalidAggregateLayout),
                    Returned::Unit => unreachable!("fields always have a bank slot"),
                }
            }
            AggregateSite::EnumTag { .. } | AggregateSite::TestVariant { .. } => {
                let direct = direct_ordinal(instruction);
                self.scratch.scalars[scalar_base + dst] =
                    unsafe { enum_tag_bits(self.heap, receiver, site, direct) }?;
            }
            AggregateSite::Mapped(_)
            | AggregateSite::WideField { .. }
            | AggregateSite::Construct { .. }
            | AggregateSite::InlineEnum { .. }
            | AggregateSite::NestedEnum { .. }
            | AggregateSite::DirectRef
            | AggregateSite::BoxEdge { .. }
            | AggregateSite::RangeBound { .. } => {
                unreachable!("linked aggregate read site")
            }
        }
        Ok(())
    }

    pub(super) fn write_struct_field(
        &mut self,
        [refs, scalars]: [usize; 2],
        receiver: u32,
        src: u32,
        site: AggregateSite,
    ) -> Result<(), Fault> {
        let AggregateSite::Field {
            tag: FieldTag::Struct,
            bank,
            offset,
        } = site
        else {
            unreachable!("linked struct write site");
        };
        let parent = self.scratch.refs[refs + receiver as usize];
        let value = match bank {
            SlotBank::Ref => Returned::Ref(self.scratch.refs[refs + src as usize]),
            SlotBank::Scalar => Returned::Scalar(self.scratch.scalars[scalars + src as usize]),
        };
        // SAFETY: the verifier and ingress preserve the exact mutable field,
        // both local types and their rooted liveness across this operation.
        unsafe { self.store_struct_field(parent, offset, value) }
    }

    pub(super) fn check_reflected_store(&self, value: Returned) -> Result<(), Fault> {
        if let Returned::Ref(slot) = value {
            self.check_parkable(slice::from_ref(&slot), false)?;
        }
        self.check_cancel()
    }

    // Both operands must be live, and offset must name the exact mutable field
    // of this struct in the value's bank. This operation cannot collect.
    unsafe fn store_struct_field(
        &mut self,
        parent: GcSlot,
        offset: usize,
        value: Returned,
    ) -> Result<(), Fault> {
        unsafe { check_field_tag(self.heap, parent, FieldTag::Struct) }?;
        unsafe { self.store_tail_element(parent, offset, value) }.map_err(|error| match error {
            Fault::Heap(GcError::InvalidIndex) => Fault::InvalidAggregateLayout,
            fault => fault,
        })
    }

    // Both operands must be live in this heap or leased literals, and the
    // caller must prove the exact mutable element type and bank.
    unsafe fn store_tail_element(
        &mut self,
        parent: GcSlot,
        offset: usize,
        value: Returned,
    ) -> Result<(), Fault> {
        match value {
            Returned::Ref(child) => {
                self.reject_host_storage(slice::from_ref(&child))?;
                unsafe { self.heap.set_ref(parent, offset, child) }?;
            }
            Returned::Scalar(bits) => unsafe { self.heap.set_scalar(parent, offset, bits) }?,
            Returned::Group(_) => return Err(Fault::InvalidAggregateLayout),
            Returned::Unit => unreachable!("tail elements always have a bank slot"),
        }
        Ok(())
    }
}

/// On tag observations C is zero or one plus the direct variant ordinal.
#[inline]
fn direct_ordinal(instruction: &PreparedInstruction) -> Option<u16> {
    instruction.flags_c().checked_sub(1).map(u16::from)
}

/// # Safety
/// The slot is live in this heap with the exact linked enum representation.
/// Only an empty variant can be immediate for a direct reference application.
#[inline]
pub(super) unsafe fn enum_tag(
    heap: &GcHeap,
    receiver: GcSlot,
    direct: Option<u16>,
) -> Result<u16, Fault> {
    if let Some(tag) = direct
        && !receiver.is_inline()
        && !receiver.is_null()
    {
        return Ok(tag);
    }
    let tag = unsafe { heap.layout_tag(receiver) }?;
    if Some(tag) == direct {
        return Err(Fault::InvalidAggregateLayout);
    }
    Ok(tag)
}

/// # Safety
/// Same exact live receiver and selected representation as `enum_tag`.
pub(super) unsafe fn check_variant(
    heap: &GcHeap,
    receiver: GcSlot,
    expected: u16,
    direct: Option<u16>,
) -> Result<(), Fault> {
    let actual = unsafe { enum_tag(heap, receiver, direct) }?;
    require_variant(expected, actual)
}

#[inline]
fn require_variant(expected: u16, actual: u16) -> Result<(), Fault> {
    if actual != expected {
        return Err(Fault::WrongEnumVariant { expected, actual });
    }
    Ok(())
}

// The receiver is a live slot of the exact linked enum layout.
#[inline]
unsafe fn enum_tag_bits(
    heap: &GcHeap,
    receiver: GcSlot,
    site: AggregateSite,
    direct: Option<u16>,
) -> Result<u64, Fault> {
    let (variants, expected) = match site {
        AggregateSite::EnumTag { variants } => (variants, None),
        AggregateSite::TestVariant { variants, expected } => (variants, Some(expected)),
        _ => unreachable!("linked enum tag site"),
    };
    let tag = unsafe { enum_tag(heap, receiver, direct) }?;
    if usize::from(tag) >= variants {
        return Err(Fault::InvalidAggregateLayout);
    }
    Ok(expected.map_or(u64::from(tag), |expected| u64::from(tag == expected)))
}

// The receiver must be live, and its exact layout is proven by the caller.
pub(super) unsafe fn read_field(
    heap: &GcHeap,
    receiver: GcSlot,
    tag: FieldTag,
    bank: SlotBank,
    offset: usize,
) -> Result<Returned, Fault> {
    unsafe { check_field_tag(heap, receiver, tag) }?;

    unsafe { read_tail_element(heap, receiver, bank, offset) }?.ok_or(Fault::InvalidAggregateLayout)
}

// The receiver is live and the caller checked the logical element's bank.
pub(super) unsafe fn read_tail_element(
    heap: &GcHeap,
    receiver: GcSlot,
    bank: SlotBank,
    offset: usize,
) -> Result<Option<Returned>, GcError> {
    Ok(match bank {
        SlotBank::Ref => unsafe { ref_at(heap, receiver, offset) }?.map(Returned::Ref),
        SlotBank::Scalar => {
            let mut inline = 0;
            unsafe { heap.value_scalars(receiver, &mut inline) }?
                .get(offset)
                .copied()
                .map(Returned::Scalar)
        }
    })
}

// The caller roots a receiver whose selected element is a reference.
#[inline]
unsafe fn ref_at(
    heap: &GcHeap,
    receiver: GcSlot,
    offset: usize,
) -> Result<Option<GcSlot>, GcError> {
    Ok(unsafe { heap.refs(receiver) }?.get(offset).copied())
}

// Caller keeps the receiver live in this heap through the check.
pub(super) unsafe fn check_field_tag(
    heap: &GcHeap,
    receiver: GcSlot,
    tag: FieldTag,
) -> Result<(), Fault> {
    if matches!(tag, FieldTag::Tuple) {
        return unsafe { heap.tuple_refs(receiver) }
            .map(|_| ())
            .ok_or(Fault::InvalidAggregateLayout);
    }
    if let FieldTag::Enum(expected) = tag {
        return unsafe { check_variant(heap, receiver, expected, None) };
    }
    unsafe { heap.struct_tag(receiver) }
        .map(|_| ())
        .ok_or(Fault::InvalidAggregateLayout)
}

// Publish before retiring the entire outgoing root window, including extra
// references a zero-input constructor ignored. Only roots are scanned.
#[inline]
fn publish_tail(refs: &mut [GcSlot], outgoing: usize, dst: usize, object: GcSlot) {
    refs[dst] = object;
    refs[outgoing..].fill(GcSlot::NULL);
}

impl Registers<'_> {
    /// Snapshot the active payload before publishing the tag. Inactive
    /// fields occupy zero words in the outgoing bank and clear every home.
    #[inline]
    pub(super) fn make_group(&mut self, instruction: &PreparedInstruction) {
        let dst = instruction.a() as usize;
        let src = instruction.b() as usize;
        let tag = u64::from(instruction.c());
        let flags = instruction.index();
        if flags & 4 == 0 {
            let bits = if flags == 0 { 0 } else { self.scalars[src] };
            self.scalars[dst..dst + 2].copy_from_slice(&[tag, bits]);
        } else {
            let [inner, bits] = match flags & 3 {
                0 => [0, 0],
                1 => [0, self.scalars[src]],
                _ => [self.scalars[src], self.scalars[src + 1]],
            };
            self.scalars[dst..dst + 3].copy_from_slice(&[tag, inner, bits]);
        }
    }

    /// The verifier admits a sole staged struct or a scalar payload.
    /// Publish the active component before retiring its exact staging home.
    #[inline]
    pub(super) fn make_mixed(&mut self, instruction: &PreparedInstruction) {
        let dst = instruction.a() as usize;
        let src = instruction.b() as usize;
        let root = usize::from(instruction.index() as u16);
        let scalar = instruction.index() >> 16 != 0;
        let (bits, edge) = if scalar {
            (self.scalars[src], GcSlot::NULL)
        } else {
            (0, self.refs[src])
        };
        self.scalars[dst..dst + 2].copy_from_slice(&[u64::from(instruction.c()), bits]);
        self.refs[root] = edge;
        if !scalar {
            self.refs[src] = GcSlot::NULL;
        }
    }

    #[inline]
    pub(super) fn copy_mixed(&mut self, instruction: &PreparedInstruction) {
        let src = instruction.b() as usize;
        let from = (instruction.index() >> 16) as usize;
        let to = usize::from(instruction.index() as u16);
        self.scalars.copy_within(
            src..src + instruction.c() as usize,
            instruction.a() as usize,
        );
        self.refs[to] = self.refs[from];
        if instruction.dispatch == Dispatch::MixedTuple {
            // Construction consumes the sole staged root. Moves and
            // argument snapshots leave their sources available to aliases.
            self.refs[from] = GcSlot::NULL;
        }
    }

    /// A failed native or interpreted check preserves every destination.
    #[inline]
    pub(super) fn group_payload(&mut self, instruction: &PreparedInstruction) -> Result<(), Fault> {
        let src = instruction.a() as usize;
        let actual = u16::try_from(self.scalars[src]).map_err(|_| Fault::InvalidAggregateLayout)?;
        require_variant(instruction.c() as u16, actual)?;
        let dst = instruction.b() as usize;
        if instruction.dispatch == Dispatch::GroupRoot {
            self.refs[dst] = self.refs[instruction.index() as usize];
        } else if instruction.index() != 0 {
            self.scalars[dst] = self.scalars[src + instruction.index() as usize];
        } else {
            self.scalars.copy_within(src + 1..src + 3, dst);
        }
        Ok(())
    }

    /// A miss leaves the registers intact for the original effect and PC.
    #[inline]
    pub(super) fn try_make_enum(
        &mut self,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
        needs_host_checks: bool,
    ) -> bool {
        let value = match body.aggregate_site(instruction.extension().bits()) {
            AggregateSite::DirectRef if !needs_host_checks => self.refs[instruction.a() as usize],
            AggregateSite::NestedEnum { tag, child } if !needs_host_checks => {
                let input = self.refs[instruction.a() as usize];
                let Some(value) = GcSlot::nested_enum(tag, child, input) else {
                    return false;
                };
                value
            }
            AggregateSite::InlineEnum { tag, payload } => {
                let bits = payload.then(|| self.scalars[instruction.b() as usize]);
                let Some(value) = GcSlot::inline_enum(tag, bits) else {
                    return false;
                };
                value
            }
            _ => return false,
        };
        publish_tail(self.refs, body.local_refs, instruction.c() as usize, value);
        true
    }

    /// Read a reference without an object tail. Publish only the logical
    /// child, after checking the original tag even when both slots coincide.
    #[inline]
    pub(super) fn project_enum_ref(
        &mut self,
        body: &PreparedFunc,
        instruction: &PreparedInstruction,
        heap: &GcHeap,
    ) -> Result<(), Fault> {
        let receiver = self.refs[instruction.a() as usize];
        let value = match instruction.flags_c() {
            DIRECT_PAYLOAD => {
                let (tag, _) = field_operand(instruction);
                // SAFETY: the exact verified receiver is rooted in this bank.
                unsafe { check_variant(heap, receiver, tag, Some(tag)) }?;
                receiver
            }
            NESTED_PAYLOAD => {
                let AggregateSite::NestedEnum { tag, child } =
                    body.aggregate_site(instruction.extension().bits())
                else {
                    unreachable!("linked nested payload");
                };
                let Some(value) = receiver.nested_payload(tag, child) else {
                    // SAFETY: the rooted input still holds the original
                    // variant. Preserve WrongEnumVariant on an inactive arm.
                    unsafe { check_variant(heap, receiver, tag, None) }?;
                    return Err(Fault::InvalidAggregateLayout);
                };
                value
            }
            _ => unreachable!("linked unboxed reference payload"),
        };
        self.refs[instruction.b() as usize] = value;
        Ok(())
    }

    /// Non-allocating field transfers only. A failed tag or bounds check
    /// leaves both banks untouched for precise faults in effect dispatch.
    /// Inline so each dispatch arm can specialize the transfer by opcode.
    #[inline(always)]
    pub(super) fn try_field(
        &mut self,
        instruction: &PreparedInstruction,
        heap: &mut GcHeap,
    ) -> bool {
        let (expected, offset) = field_operand(instruction);
        let parent = self.refs[instruction.a() as usize];
        let slot = instruction.b() as usize;
        if instruction.opcode() == Opcode::GetEnumPayloadScalar {
            // SAFETY: the bank roots this exact enum. The ordinary reader
            // checks the active tag and bank offset before publication.
            let Ok(Returned::Scalar(bits)) = (unsafe {
                read_field(
                    heap,
                    parent,
                    FieldTag::Enum(expected),
                    SlotBank::Scalar,
                    offset,
                )
            }) else {
                return false;
            };
            self.scalars[slot] = bits;
            return true;
        }
        let variant = (instruction.opcode() == Opcode::GetEnumPayloadRef).then_some(expected);
        // SAFETY: the active bank roots this exact verified receiver.
        let Some((refs, scalars)) = (unsafe { heap.fields(parent, variant) }) else {
            return false;
        };
        match instruction.opcode() {
            Opcode::GetStructFieldRef | Opcode::GetEnumPayloadRef => {
                let Some(&edge) = refs.get(offset) else {
                    return false;
                };
                self.refs[slot] = edge;
            }
            Opcode::GetStructFieldScalar => {
                let Some(&bits) = scalars.get(offset) else {
                    return false;
                };
                self.scalars[slot] = bits;
            }
            Opcode::SetStructFieldScalar => {
                // SAFETY: the verifier proved the exact mutable scalar
                // field and representation. The read loans have ended.
                return unsafe { heap.set_scalar(parent, offset, self.scalars[slot]) }.is_ok();
            }
            _ => unreachable!("verified field transfer"),
        }
        true
    }

    #[inline(always)]
    pub(super) fn try_enum_tag(
        &mut self,
        instruction: &PreparedInstruction,
        heap: &mut GcHeap,
    ) -> bool {
        let site = AggregateSite::tag(instruction);
        let receiver = self.refs[instruction.a() as usize];
        // SAFETY: the live verified local keeps the exact enum receiver here.
        let Ok(value) =
            (unsafe { enum_tag_bits(heap, receiver, site, direct_ordinal(instruction)) })
        else {
            return false;
        };
        self.scalars[instruction.b() as usize] = value;
        true
    }
}
