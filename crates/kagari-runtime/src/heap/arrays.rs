//! Physical storage shared by fixed arrays and opaque foundation buffers.
//! The verified caller owns exact element identity, access rights and Host
//! containment. A physical kind alone cannot distinguish two managed types.
//! No operation lends a tail or roots a returned slot across a safepoint.

use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::scalar::Scalar;

use super::{GcError, GcHeap, GcSlot, page::SLOT_SIZES, storage::arrays::ArrayLayout};

#[cfg(test)]
mod tests;

/// Stored in the array header, never serialized as executable type evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub(crate) enum ArrayKind {
    Never,
    Unit,
    Bool,
    Char,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Ref,
}

impl ArrayKind {
    pub(crate) fn for_element(element: &Ty) -> Self {
        let TyKind::Builtin(builtin) = element.kind() else {
            return Self::Ref;
        };
        match builtin {
            BuiltinType::Never => Self::Never,
            BuiltinType::Unit => Self::Unit,
            BuiltinType::Bool => Self::Bool,
            BuiltinType::Char => Self::Char,
            BuiltinType::I8 => Self::I8,
            BuiltinType::I16 => Self::I16,
            BuiltinType::I32 => Self::I32,
            BuiltinType::I64 => Self::I64,
            BuiltinType::U8 => Self::U8,
            BuiltinType::U16 => Self::U16,
            BuiltinType::U32 => Self::U32,
            BuiltinType::U64 => Self::U64,
            BuiltinType::F32 => Self::F32,
            BuiltinType::F64 => Self::F64,
            BuiltinType::String => Self::Ref,
        }
    }

    pub(super) fn width(self) -> usize {
        match self {
            Self::Never | Self::Unit => 0,
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::Char | Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 => 8,
            Self::Ref => size_of::<GcSlot>(),
        }
    }

    #[inline(always)]
    pub(super) fn admits(self, bits: u64) -> bool {
        match self {
            Self::Never | Self::Ref => false,
            Self::Unit => <()>::decode(bits).is_some(),
            Self::Bool => bool::decode(bits).is_some(),
            Self::Char => char::decode(bits).is_some(),
            Self::I8 => i8::decode(bits).is_some(),
            Self::I16 => i16::decode(bits).is_some(),
            Self::I32 => i32::decode(bits).is_some(),
            Self::U8 => u8::decode(bits).is_some(),
            Self::U16 => u16::decode(bits).is_some(),
            Self::U32 => u32::decode(bits).is_some(),
            Self::F32 => f32::decode(bits).is_some(),
            Self::I64 | Self::U64 | Self::F64 => true,
        }
    }
}

/// One incoming value, not a root. Managed inputs must pass retention checks.
pub(crate) enum ArrayValue {
    Scalar(u64),
    Ref(GcSlot),
}

/// Complete inputs for a fixed array. Only Buffer allocation permits holes.
#[derive(Clone, Copy)]
pub(crate) enum ArrayInit<'a> {
    Scalars(ArrayKind, &'a [u64]),
    Refs(&'a [GcSlot]),
    RepeatScalar(ArrayKind, u64, u32),
    RepeatRef(GcSlot, u32),
}

impl GcHeap {
    /// Allocate zero scalars or NULL managed slots. Never has only the empty layout.
    /// `poll` is the actor's allocation safepoint. Keep all inputs in live banks
    /// or scoped roots; install the result in a reserved root before polling again.
    pub(crate) fn alloc_array<E: From<GcError>>(
        &mut self,
        kind: ArrayKind,
        count: u32,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        // SAFETY: zero initialization introduces no edges.
        unsafe { self.allocate_array(kind, count, None, poll) }
    }

    /// # Safety
    /// Inputs must be exact, storable values. All edges must be live in this
    /// actor or leased literals and stay rooted across `poll`. Publish the
    /// returned slot before any further safepoint.
    pub(crate) unsafe fn init_array<E: From<GcError>>(
        &mut self,
        init: ArrayInit<'_>,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        let (kind, count) = match init {
            ArrayInit::Scalars(kind, values)
                if kind != ArrayKind::Ref && values.iter().all(|&bits| kind.admits(bits)) =>
            {
                (kind, values.len())
            }
            ArrayInit::Refs(values) if !values.iter().any(|slot| slot.is_null()) => {
                (ArrayKind::Ref, values.len())
            }
            ArrayInit::RepeatScalar(kind, bits, count) if kind.admits(bits) => {
                (kind, count as usize)
            }
            ArrayInit::RepeatRef(slot, count) if !slot.is_null() => {
                (ArrayKind::Ref, count as usize)
            }
            _ => return Err(GcError::InvalidSlot.into()),
        };
        let count = u32::try_from(count).map_err(|_| GcError::LayoutOverflow)?;
        // SAFETY: the shape was derived from these exact, rooted inputs.
        unsafe { self.allocate_array(kind, count, Some(init), poll) }
    }

    // The initializer must match the layout and retain its inputs through poll.
    unsafe fn allocate_array<E: From<GcError>>(
        &mut self,
        kind: ArrayKind,
        count: u32,
        init: Option<ArrayInit<'_>>,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        let layout = ArrayLayout::new(kind, count);
        // Preserve the pre-allocation safepoint even on target layout overflow.
        // Large individual blocks contribute pressure even on unbounded heaps;
        // small slots use the ordinary page-stride quota policy.
        let upcoming = layout.as_ref().map_or(0, |layout| {
            let size = layout.complete.size();
            if size > SLOT_SIZES[SLOT_SIZES.len() - 1] {
                size
            } else {
                self.upcoming_object_bytes(layout.complete)
            }
        });
        poll(self, upcoming)?;
        let layout = layout?;
        let (ptr, large) = self.reserve_object_storage(layout.complete)?;
        // SAFETY: the reservation fits this exact tail. Initialization cannot
        // fail, collect or reenter after the collector has taken ownership.
        unsafe { layout.initialize(ptr, large, init) };
        Ok(GcSlot::from_ptr(ptr))
    }

    /// # Safety
    /// `slot` must be live in this actor for the duration of the access.
    pub(crate) unsafe fn array_len(&self, slot: GcSlot) -> Result<usize, GcError> {
        Ok(unsafe { slot.array() }?.len)
    }

    /// # Safety
    /// `slot` must be live in this actor and have the verified scalar element type.
    #[inline]
    pub(crate) unsafe fn array_scalar(&self, slot: GcSlot, index: usize) -> Result<u64, GcError> {
        unsafe { slot.array()?.scalar(index) }
    }

    /// A hole is `InvalidSlot`, not an inline enum or a Script value.
    /// # Safety
    /// The receiver must be live in this actor. Root the result before any
    /// safepoint or replacement that could remove its last edge.
    #[inline]
    pub(crate) unsafe fn array_ref(&self, slot: GcSlot, index: usize) -> Result<GcSlot, GcError> {
        unsafe { slot.array()?.reference(index) }
    }

    /// # Safety
    /// The caller must own mutable access to this live, exact scalar storage.
    #[inline]
    pub(crate) unsafe fn array_set_scalar(
        &mut self,
        slot: GcSlot,
        index: usize,
        bits: u64,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.insert(index, 0, ArrayValue::Scalar(bits)) }
    }

    /// # Safety
    /// The receiver must be live and writable. The child must be an admitted
    /// exact element with the same edge and lifetime contract as `alloc`.
    pub(crate) unsafe fn array_set_ref(
        &mut self,
        slot: GcSlot,
        index: usize,
        child: GcSlot,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.insert(index, 0, ArrayValue::Ref(child)) }
    }

    /// Copy physical slots, including holes. Both ranges are checked before mutation.
    /// # Safety
    /// Both slots must be live in this actor, with identical verified element
    /// types. The destination must be a writable Buffer, never a fixed array.
    pub(crate) unsafe fn array_copy(
        &mut self,
        src: GcSlot,
        from: usize,
        dst: GcSlot,
        to: usize,
        count: usize,
    ) -> Result<(), GcError> {
        unsafe { src.array()?.copy_to(from, dst.array()?, to, count) }
    }

    /// Exchange physical slots, including holes, without exposing either as a value.
    /// # Safety
    /// `slot` must be a live, writable Buffer in this actor.
    pub(crate) unsafe fn array_swap(
        &mut self,
        slot: GcSlot,
        left: usize,
        right: usize,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.swap(left, right) }
    }

    /// Shift `count` slots right and replace `start` in a single commit.
    /// # Safety
    /// `slot` must be a live, writable Buffer. The exact incoming value must
    /// satisfy the same admission and liveness contract as `array_set_ref`.
    pub(crate) unsafe fn array_shift_right(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
        value: ArrayValue,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.insert(start, count, value) }
    }

    /// Remove `start`, shifting `count` successors left and retiring the last edge.
    /// # Safety
    /// `slot` must be a live, writable Buffer in this actor.
    pub(crate) unsafe fn array_shift_left(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.remove(start, count) }
    }

    /// Sever managed edges; scalar bits are not erased.
    /// # Safety
    /// `slot` must be a live, writable Buffer in this actor, not a fixed array.
    pub(crate) unsafe fn array_release(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.release(start, count) }
    }
}
