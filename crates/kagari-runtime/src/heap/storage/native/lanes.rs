//! Runtime-owned backing lanes for open-generic Native payloads.

use std::{
    alloc::Layout,
    any::TypeId,
    cell::Cell,
    ops::Range,
    ptr::{self, NonNull},
    slice,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use thiserror::Error;

use crate::{
    heap::{GcError, GcHeap, GcSlot, object_storage_bytes, page::Classes, storage::Block},
    native::payload::NativeData,
    scalar::Scalar,
};

use super::{EdgeVisitor, GcPtr, NativeObject, NativeVTable};

pub(crate) mod bytes;
mod dense;
pub(crate) mod resize;
pub(crate) mod ring;
mod structural;

/// Physical lane descriptor. The caller checks the semantic type of a `Ref`
/// and uses the bound layout and position to identify the lane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LaneKind {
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

impl LaneKind {
    pub(crate) fn width(self) -> usize {
        match self {
            Self::Unit => 0,
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::Char | Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 => 8,
            Self::Ref => size_of::<GcSlot>(),
        }
    }

    fn layout(self, capacity: usize) -> Result<Layout, GcError> {
        if self == Self::Ref {
            return Layout::array::<GcSlot>(capacity).map_err(|_| GcError::LayoutOverflow);
        }
        let width = self.width();
        let size = width.checked_mul(capacity).ok_or(GcError::LayoutOverflow)?;
        Layout::from_size_align(size, width.max(1)).map_err(|_| GcError::LayoutOverflow)
    }

    #[inline]
    pub(crate) fn valid_scalar(self, bits: u64) -> bool {
        match self {
            Self::Unit | Self::Ref => false,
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

    fn extend(self, bits: u64) -> u64 {
        match self {
            Self::I8 => bits as i8 as u64,
            Self::I16 => bits as i16 as u64,
            Self::I32 => bits as i32 as u64,
            _ => bits,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LaneLayout {
    Prefix(LaneKind),
    Ring(LaneKind),
}

impl LaneLayout {
    fn kind(self) -> LaneKind {
        match self {
            Self::Prefix(kind) | Self::Ring(kind) => kind,
        }
    }
}

/// Internal carriers; a reference names an active `heap.scoped` entry, never
/// a detached slot. A NULL entry represents an initialized hole.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LaneValue {
    Unit,
    Scalar(u64),
    Ref(usize),
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub(crate) enum LaneError {
    #[error(transparent)]
    Heap(#[from] GcError),

    #[error("invalid native lane value or missing scoped destination")]
    InvalidValue,

    #[error("native lane owner is protected against this access")]
    AccessConflict,

    #[error("native lane revision exhausted")]
    RevisionOverflow,

    #[error("native lane operation cancelled")]
    Cancelled,
}

#[derive(Clone, Copy)]
pub(crate) enum LaneEntry {
    Unit,
    Scalar(u64),
    Ref(GcSlot),
}

impl LaneEntry {
    fn into_value(self, scoped: &mut [GcSlot], out: Option<usize>) -> Result<LaneValue, LaneError> {
        match self {
            Self::Unit => Ok(LaneValue::Unit),
            Self::Scalar(bits) => Ok(LaneValue::Scalar(bits)),
            Self::Ref(slot) => {
                if slot.is_null() {
                    return Err(GcError::InvalidSlot.into());
                }
                let out = out.ok_or(LaneError::InvalidValue)?;
                *scoped.get_mut(out).ok_or(GcError::InvalidIndex)? = slot;
                Ok(LaneValue::Ref(out))
            }
        }
    }
}

struct Lane {
    kind: LaneKind,
    len: usize,
    capacity: usize,
    ring_head: Option<usize>,
    block: Option<Block>,
    // Only populated during a non-collecting resize transaction. Keeping the
    // staging token here avoids an extra unaccounted allocation per resize.
    staged: Option<Block>,
}

impl Lane {
    fn new(layout: LaneLayout) -> Self {
        Self {
            kind: layout.kind(),
            len: 0,
            capacity: 0,
            ring_head: matches!(layout, LaneLayout::Ring(_)).then_some(0),
            block: None,
            staged: None,
        }
    }

    fn bytes(&self) -> usize {
        self.block.as_ref().map_or(0, Block::size)
    }

    fn is_prefix(&self) -> bool {
        self.ring_head.is_none()
    }

    fn check_prefix(&self) -> Result<(), LaneError> {
        if self.is_prefix() {
            Ok(())
        } else {
            Err(LaneError::InvalidValue)
        }
    }

    fn live_ranges(&self) -> [Range<usize>; 2] {
        let head = self.ring_head.unwrap_or(0);
        let tail_len = self.len.min(self.capacity - head);
        [head..head + tail_len, 0..self.len - tail_len]
    }

    fn refs(&self) -> &[GcSlot] {
        assert!(self.is_prefix() && self.kind == LaneKind::Ref);
        // SAFETY: a prefix lane initializes precisely this range.
        unsafe { self.refs_at(0..self.len) }
    }

    /// # Safety
    /// This is a reference lane and the entire range is initialized.
    unsafe fn refs_at(&self, range: Range<usize>) -> &[GcSlot] {
        if range.is_empty() {
            return &[];
        }
        let block = self.block.as_ref().expect("nonempty edge lane has storage");
        // SAFETY: the initialized range is in bounds. Writes and relocation
        // require exclusive access, and tracing never mutates the lane.
        unsafe {
            slice::from_raw_parts(block.base().cast::<GcSlot>().add(range.start), range.len())
        }
    }

    fn scalar(&self, index: usize) -> u64 {
        assert!(
            self.is_prefix()
                && index < self.len
                && self.kind.width() != 0
                && self.kind != LaneKind::Ref
        );
        // SAFETY: prefix and bounds are checked.
        unsafe { self.scalar_at(index) }
    }

    /// # Safety
    /// This is a non-Unit scalar lane and `index` is initialized.
    unsafe fn scalar_at(&self, index: usize) -> u64 {
        let block = self.block.as_ref().expect("scalar lane has storage");
        let width = self.kind.width();
        // SAFETY: index is initialized and the layout supplies width/alignment.
        let bits = unsafe {
            let ptr = block.base().add(index * width);
            match width {
                1 => u64::from(ptr.read()),
                2 => u64::from(ptr.cast::<u16>().read()),
                4 => u64::from(ptr.cast::<u32>().read()),
                8 => ptr.cast::<u64>().read(),
                _ => unreachable!(),
            }
        };
        self.kind.extend(bits)
    }

    fn prepare(&self, value: LaneValue, scoped: &[GcSlot]) -> Result<LaneEntry, LaneError> {
        match value {
            LaneValue::Unit if self.kind == LaneKind::Unit => Ok(LaneEntry::Unit),
            LaneValue::Scalar(bits) if self.kind.valid_scalar(bits) => Ok(LaneEntry::Scalar(bits)),
            LaneValue::Ref(source) if self.kind == LaneKind::Ref => Ok(LaneEntry::Ref(
                *scoped.get(source).ok_or(GcError::InvalidIndex)?,
            )),
            _ => Err(LaneError::InvalidValue),
        }
    }

    fn prepare_push(&self, value: LaneValue, scoped: &[GcSlot]) -> Result<LaneEntry, LaneError> {
        if self.len == self.capacity {
            return Err(GcError::InvalidIndex.into());
        }
        self.prepare(value, scoped)
    }

    /// # Safety
    /// The entry was prepared for this lane during this loan and `index` is
    /// within its capacity. This does not publish live length or head changes.
    unsafe fn write_prepared(&mut self, index: usize, entry: LaneEntry) {
        debug_assert!(index < self.capacity);
        if matches!(entry, LaneEntry::Unit) {
            return;
        }
        let block = self
            .block
            .as_ref()
            .expect("non-Unit lane has reserved storage");
        let width = self.kind.width();
        // SAFETY: the checked kind supplies width and alignment, and the
        // reserved destination is in bounds. The write doesn't read it.
        unsafe {
            let ptr = block.base().add(index * width);
            match entry {
                LaneEntry::Ref(slot) => ptr.cast::<GcSlot>().write(slot),
                LaneEntry::Scalar(bits) => match width {
                    1 => ptr.write(bits as u8),
                    2 => ptr.cast::<u16>().write(bits as u16),
                    4 => ptr.cast::<u32>().write(bits as u32),
                    8 => ptr.cast::<u64>().write(bits),
                    _ => unreachable!(),
                },
                LaneEntry::Unit => unreachable!(),
            }
        }
    }

    /// # Safety
    /// `prepare_push` succeeded for this entry and lane, which has not changed.
    unsafe fn push_prepared(&mut self, entry: LaneEntry) {
        // SAFETY: preparation checked the type and the length is below capacity.
        unsafe { self.write_prepared(self.len, entry) };
        self.len += 1;
    }

    fn swap(&mut self, a: usize, b: usize) -> Result<(), GcError> {
        if a >= self.len || b >= self.len {
            return Err(GcError::InvalidIndex);
        }
        if a == b || self.kind == LaneKind::Unit {
            return Ok(());
        }
        let block = self.block.as_ref().expect("nonempty lane has storage");
        // SAFETY: both distinct entries are in bounds, non-overlapping, and
        // initialized. Copy reference elements as pointers, not scalar bits.
        unsafe {
            if self.kind == LaneKind::Ref {
                let base = block.base().cast::<GcSlot>();
                ptr::swap_nonoverlapping(base.add(a), base.add(b), 1);
            } else {
                let width = self.kind.width();
                let base = block.base();
                ptr::swap_nonoverlapping(base.add(a * width), base.add(b * width), width);
            }
        }
        Ok(())
    }
}

/// The immutable-count directory is also exactly laid out and heap-accounted.
struct Lanes {
    block: Option<Block>,
    len: usize,
}

impl Lanes {
    fn layout(len: usize) -> Result<Layout, GcError> {
        Layout::array::<Lane>(len).map_err(|_| GcError::LayoutOverflow)
    }

    fn new(layouts: &[LaneLayout]) -> Result<Self, GcError> {
        if layouts.is_empty() {
            return Ok(Self {
                block: None,
                len: 0,
            });
        }
        let block = Block::new(Self::layout(layouts.len())?)?;
        let base = block.base().cast::<Lane>();
        for (index, &layout) in layouts.iter().enumerate() {
            // SAFETY: the exact directory layout has space and alignment for
            // this entry, written once before exposing the initialized slice.
            unsafe { base.add(index).write(Lane::new(layout)) };
        }
        Ok(Self {
            block: Some(block),
            len: layouts.len(),
        })
    }

    fn entries(&self) -> &[Lane] {
        let Some(block) = &self.block else { return &[] };
        // SAFETY: the directory contains exactly len initialized descriptors.
        unsafe { slice::from_raw_parts(block.base().cast(), self.len) }
    }

    fn entries_mut(&mut self) -> &mut [Lane] {
        let Some(block) = &mut self.block else {
            return &mut [];
        };
        // SAFETY: the directory contains len descriptors and the loan is unique.
        unsafe { slice::from_raw_parts_mut(block.base().cast(), self.len) }
    }

    fn bytes(&self) -> usize {
        self.block.as_ref().map_or(0, Block::size)
            + self.entries().iter().map(Lane::bytes).sum::<usize>()
    }
}

impl Drop for Lanes {
    fn drop(&mut self) {
        // SAFETY: each descriptor owns its blocks; tear it down before the
        // directory allocation is released. Neither touches referenced objects.
        unsafe { ptr::drop_in_place(self.entries_mut()) };
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), LaneError> {
    if EXECUTION_CANCELLATION && cancel.check().is_err() {
        Err(LaneError::Cancelled)
    } else {
        Ok(())
    }
}

/// Metadata and Runtime state live inline. The published wrapper never moves
/// out of its owner, and checks/access project disjoint fields of the wrapper.
struct LanePayload<T: NativeData> {
    data: T,
    lanes: Lanes,
    guard: Cell<usize>,
    revision: u64,
}

impl<T: NativeData> LanePayload<T> {
    const VTABLE: NativeVTable = NativeVTable {
        rust_type: TypeId::of::<Self>(),
        trace: Some(Self::trace),
        drop: Some(NativeObject::<Self>::destroy),
        owned_bytes: Some(Self::owned_bytes),
    };

    unsafe fn trace(ptr: GcPtr, visit: &mut EdgeVisitor<'_>) -> Result<(), GcError> {
        let object = ptr.0.cast::<NativeObject<Self>>().as_ptr();
        // SAFETY: exact installed vtable; do not borrow the prefix, which the
        // marker may update when it visits a self/back edge.
        let lanes = unsafe { &(*object).payload.lanes };
        for lane in lanes.entries() {
            if lane.kind == LaneKind::Ref {
                for range in lane
                    .live_ranges()
                    .into_iter()
                    .filter(|range| !range.is_empty())
                {
                    // SAFETY: these are precisely the initialized live reference runs.
                    visit(unsafe { lane.refs_at(range) })?;
                }
            }
        }
        Ok(())
    }

    unsafe fn owned_bytes(ptr: GcPtr) -> usize {
        let object = ptr.0.cast::<NativeObject<Self>>().as_ptr();
        // SAFETY: exact installed vtable, called before finalizing a live owner.
        unsafe { (*object).payload.lanes.bytes() }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LaneGuardMode {
    Exclusive,
    Probe,
}

const EXCLUSIVE: usize = usize::MAX;

/// Actor-local access permission across a reentrant call, not an owner root.
/// The caller of `enter_lane_guard` must keep the owner rooted until Drop.
pub(crate) struct LaneGuard {
    word: NonNull<Cell<usize>>,
    mode: LaneGuardMode,
}

impl Drop for LaneGuard {
    fn drop(&mut self) {
        // SAFETY: acquisition requires the owner to survive until this guard
        // drops. Only shared Cell access is used for the lifetime of the guard.
        let word = unsafe { self.word.as_ref() };
        word.set(match self.mode {
            LaneGuardMode::Exclusive => 0,
            LaneGuardMode::Probe => word.get() - 1,
        });
    }
}

fn check_access(
    word: &Cell<usize>,
    guard: Option<&LaneGuard>,
    write: bool,
) -> Result<(), LaneError> {
    let permitted = match word.get() {
        0 => true,
        EXCLUSIVE => guard.is_some_and(|guard| guard.word == NonNull::from(word)),
        _ => !write,
    };
    if permitted {
        Ok(())
    } else {
        Err(LaneError::AccessConflict)
    }
}

enum LaneAccess<'a> {
    Read(&'a [Lane], &'a u64),
    Write(&'a mut [Lane], &'a mut u64),
}

/// A non-collecting lane loan. Reference outputs are handed off into reserved
/// scoped entries before returning from the loan, including on removal.
pub(crate) struct LaneViews<'a> {
    access: LaneAccess<'a>,
    scoped: &'a mut [GcSlot],
}

/// A checked prefix tied to this loan. Reusing it cannot observe a resize
/// or ring conversion between the shape check and the indexed read.
pub(crate) struct Prefix<'a>(&'a Lane);

impl Prefix<'_> {
    pub(crate) fn kind(&self) -> LaneKind {
        self.0.kind
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len
    }

    pub(crate) fn capacity(&self) -> usize {
        self.0.capacity
    }

    #[inline]
    pub(crate) fn lookup(&self, index: usize) -> Option<LaneEntry> {
        let lane = self.0;
        if index >= lane.len {
            return None;
        }
        Some(match lane.kind {
            LaneKind::Unit => LaneEntry::Unit,
            LaneKind::Ref => LaneEntry::Ref(lane.refs()[index]),
            _ => LaneEntry::Scalar(lane.scalar(index)),
        })
    }
}

impl LaneViews<'_> {
    fn entries(&self) -> &[Lane] {
        match &self.access {
            LaneAccess::Read(lanes, _) => lanes,
            LaneAccess::Write(lanes, _) => lanes,
        }
    }

    fn lane(&self, lane: usize) -> Result<&Lane, LaneError> {
        let lane = self.entries().get(lane).ok_or(GcError::InvalidIndex)?;
        lane.check_prefix()?;
        Ok(lane)
    }

    fn lane_mut<'a>(
        access: &'a mut LaneAccess<'_>,
        lane: usize,
    ) -> Result<&'a mut Lane, LaneError> {
        let LaneAccess::Write(lanes, _) = access else {
            return Err(LaneError::AccessConflict);
        };
        let lane = lanes.get_mut(lane).ok_or(GcError::InvalidIndex)?;
        lane.check_prefix()?;
        Ok(lane)
    }

    #[inline]
    pub(crate) fn kind(&self, lane: usize) -> Result<LaneKind, LaneError> {
        Ok(self.lane(lane)?.kind)
    }

    pub(crate) fn len(&self, lane: usize) -> Result<usize, LaneError> {
        Ok(self.lane(lane)?.len)
    }

    pub(crate) fn capacity(&self, lane: usize) -> Result<usize, LaneError> {
        Ok(self.lane(lane)?.capacity)
    }

    pub(crate) fn revision(&self) -> u64 {
        match &self.access {
            LaneAccess::Read(_, revision) => **revision,
            LaneAccess::Write(_, revision) => **revision,
        }
    }

    /// Advance at the caller's logical commit point, after fallible prepare
    /// work and before applying the structural change. Capacity edits never
    /// call this method. At exhaustion the caller must leave the edit uncommitted.
    pub(crate) fn mark_structural(&mut self) -> Result<(), LaneError> {
        let LaneAccess::Write(_, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        **revision = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        Ok(())
    }

    /// Read a live element. The owner must stay rooted and unchanged until
    /// any copied reference has been protected.
    #[inline]
    pub(crate) fn lookup(&self, lane: usize, index: usize) -> Result<Option<LaneEntry>, LaneError> {
        Ok(self.prefix(lane)?.lookup(index))
    }

    #[inline]
    pub(crate) fn prefix(&self, lane: usize) -> Result<Prefix<'_>, LaneError> {
        self.lane(lane).map(Prefix)
    }

    pub(crate) fn get(
        &mut self,
        lane: usize,
        index: usize,
        out: Option<usize>,
    ) -> Result<LaneValue, LaneError> {
        self.lookup(lane, index)?
            .ok_or(GcError::InvalidIndex)?
            .into_value(self.scoped, out)
    }

    #[inline]
    pub(crate) fn replace(
        &mut self,
        lane: usize,
        index: usize,
        value: LaneValue,
    ) -> Result<bool, LaneError> {
        let lane = Self::lane_mut(&mut self.access, lane)?;
        if index >= lane.len {
            return Ok(false);
        }
        let entry = lane.prepare(value, self.scoped)?;
        // SAFETY: the entry matches this lane and the index is initialized.
        unsafe { lane.write_prepared(index, entry) };
        Ok(true)
    }

    pub(crate) fn push(&mut self, lane: usize, value: LaneValue) -> Result<(), LaneError> {
        let lane = Self::lane_mut(&mut self.access, lane)?;
        let entry = lane.prepare_push(value, self.scoped)?;
        // SAFETY: the lane has not changed since preparation.
        unsafe { lane.push_prepared(entry) };
        Ok(())
    }

    /// Append to distinct lanes at their common end and advance revision once.
    pub(crate) fn push_row<const N: usize>(
        &mut self,
        fields: [(usize, LaneValue); N],
    ) -> Result<(), LaneError> {
        let (entries, next) = self.prepare_row(fields, |_, lane| Ok(lane.capacity))?;
        let LaneAccess::Write(lanes, revision) = &mut self.access else {
            return Err(LaneError::AccessConflict);
        };
        for ((index, _), entry) in fields.into_iter().zip(entries) {
            // SAFETY: every index and entry was checked, and each lane is distinct.
            unsafe { lanes[index].push_prepared(entry) };
        }
        **revision = next;
        Ok(())
    }

    fn prepare_row<const N: usize>(
        &self,
        fields: [(usize, LaneValue); N],
        capacity: impl Fn(usize, &Lane) -> Result<usize, LaneError>,
    ) -> Result<([LaneEntry; N], u64), LaneError> {
        let LaneAccess::Write(lanes, revision) = &self.access else {
            return Err(LaneError::AccessConflict);
        };
        let &(first, _) = fields.first().ok_or(GcError::InvalidIndex)?;
        let row = lanes.get(first).ok_or(GcError::InvalidIndex)?.len;
        let mut entries = [LaneEntry::Unit; N];
        for (i, &(index, value)) in fields.iter().enumerate() {
            let lane = lanes.get(index).ok_or(GcError::InvalidIndex)?;
            lane.check_prefix()?;
            if lane.len != row
                || fields[..i].iter().any(|&(previous, _)| previous == index)
                || row >= capacity(index, lane)?
            {
                return Err(GcError::InvalidIndex.into());
            }
            entries[i] = lane.prepare(value, self.scoped)?;
        }
        let next = revision.checked_add(1).ok_or(LaneError::RevisionOverflow)?;
        Ok((entries, next))
    }

    pub(crate) fn pop(
        &mut self,
        lane: usize,
        out: Option<usize>,
    ) -> Result<Option<LaneValue>, LaneError> {
        let len = Self::lane_mut(&mut self.access, lane)?.len;
        let Some(last) = len.checked_sub(1) else {
            return Ok(None);
        };
        let value = self.get(lane, last, out)?;
        Self::lane_mut(&mut self.access, lane)?.len = last;
        Ok(Some(value))
    }

    pub(crate) fn swap(&mut self, lane: usize, a: usize, b: usize) -> Result<(), LaneError> {
        Ok(Self::lane_mut(&mut self.access, lane)?.swap(a, b)?)
    }

    pub(crate) fn truncate(&mut self, lane: usize, len: usize) -> Result<(), LaneError> {
        let lane = Self::lane_mut(&mut self.access, lane)?;
        // Nothing outside the new prefix is read or traced, even on relocation.
        lane.len = lane.len.min(len);
        Ok(())
    }
}

impl GcHeap {
    pub(crate) fn upcoming_lane_native_bytes<T: NativeData>(
        &self,
        layouts: &[LaneLayout],
    ) -> Result<usize, GcError> {
        let layout = Layout::new::<NativeObject<LanePayload<T>>>();
        let inline = object_storage_bytes(layout, Classes::class_for(layout));
        inline
            .checked_add(Lanes::layout(layouts.len())?.size())
            .ok_or(GcError::LayoutOverflow)
    }

    /// Allocate the inline owner and its directory, initially with empty lanes.
    /// Does not collect; root the returned slot before the next safepoint.
    pub(crate) fn alloc_lane_native<T: NativeData>(
        &mut self,
        tag: u16,
        data: T,
        layouts: &[LaneLayout],
    ) -> Result<GcSlot, GcError> {
        self.check_quarantine()?;
        let live_bytes = self.admit_bytes(self.upcoming_lane_native_bytes::<T>(layouts)?)?;
        let payload = LanePayload {
            data,
            lanes: Lanes::new(layouts)?,
            guard: Cell::new(0),
            revision: 0,
        };
        let scan = layouts.iter().any(|layout| layout.kind() == LaneKind::Ref);
        // SAFETY: this table describes the exact wrapper and all lanes are empty.
        let owner = unsafe { self.install_native(tag, payload, &LanePayload::<T>::VTABLE, scan)? };
        self.live_bytes = live_bytes;
        Ok(owner)
    }

    /// # Safety
    /// A non-null `owner` must designate its original live object in this heap
    /// or a leased literal (which will fail the kind check). Scoped indices
    /// used by `run` must belong to the caller's active root scopes. Ingress
    /// refs must be same-heap objects, NULL, or literals leased by the owner's
    /// lineage for at least the lifetime of the stored edge.
    pub(crate) unsafe fn read_lane_native<T: NativeData, R>(
        &mut self,
        owner: GcSlot,
        tag: u16,
        guard: Option<&LaneGuard>,
        run: impl FnOnce(&T, LaneViews<'_>) -> R,
    ) -> Result<R, LaneError> {
        // SAFETY: the caller establishes the owner; these are disjoint loans.
        let payload =
            unsafe { self.checked_native_slot::<LanePayload<T>>(owner, tag, true)? }.as_ptr();
        unsafe {
            check_access(&(*payload).guard, guard, false)?;
            let views = LaneViews {
                access: LaneAccess::Read((*payload).lanes.entries(), &(*payload).revision),
                scoped: &mut self.scoped,
            };
            Ok(run(&(*payload).data, views))
        }
    }

    /// # Safety
    /// Same ownership and scoped-slot ingress requirements as `read_lane_native`.
    pub(crate) unsafe fn edit_lane_native<T: NativeData, R>(
        &mut self,
        owner: GcSlot,
        tag: u16,
        guard: Option<&LaneGuard>,
        run: impl FnOnce(&mut T, LaneViews<'_>) -> R,
    ) -> Result<R, LaneError> {
        // SAFETY: the caller establishes the owner; these are disjoint loans
        // excluding the guard cell, which may be used across reentrant calls.
        let payload =
            unsafe { self.checked_native_slot::<LanePayload<T>>(owner, tag, true)? }.as_ptr();
        unsafe {
            check_access(&(*payload).guard, guard, true)?;
            let views = LaneViews {
                access: LaneAccess::Write((*payload).lanes.entries_mut(), &mut (*payload).revision),
                scoped: &mut self.scoped,
            };
            Ok(run(&mut (*payload).data, views))
        }
    }

    /// # Safety
    /// The owner must meet the same requirements as `read_lane_native` and
    /// remain rooted in this heap until the returned guard has been dropped,
    /// including on unwind. Do not leak or transfer the guard out of the actor.
    pub(crate) unsafe fn enter_lane_guard<T: NativeData>(
        &mut self,
        owner: GcSlot,
        tag: u16,
        mode: LaneGuardMode,
    ) -> Result<LaneGuard, LaneError> {
        // SAFETY: owner stays pinned; only a shared pointer to the Cell escapes.
        let payload =
            unsafe { self.checked_native_slot::<LanePayload<T>>(owner, tag, true)? }.as_ptr();
        let word = unsafe { &(*payload).guard };
        let active = word.get();
        word.set(match mode {
            LaneGuardMode::Exclusive if active == 0 => EXCLUSIVE,
            LaneGuardMode::Probe if active < EXCLUSIVE - 1 => active + 1,
            _ => return Err(LaneError::AccessConflict),
        });
        Ok(LaneGuard {
            word: NonNull::from(word),
            mode,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use crate::heap::{
        storage::native::lanes::resize::{NO_REBUILD, ResizeTarget::Preserve},
        strings::StringLiteralPool,
    };

    use super::*;

    const TAG: u16 = 21;

    #[test]
    fn scalar_lanes_keep_exact_width_and_reject_noncanonical_carriers() {
        let cases = [
            (LaneKind::Unit, 0, LaneValue::Unit, Some(1)),
            (LaneKind::Bool, 1, LaneValue::Scalar(1), Some(2)),
            (LaneKind::Char, 4, LaneValue::Scalar(0x1f600), Some(0xd800)),
            (
                LaneKind::I8,
                1,
                LaneValue::Scalar((-1_i8).encode()),
                Some(255),
            ),
            (
                LaneKind::I16,
                2,
                LaneValue::Scalar((-2_i16).encode()),
                Some(65534),
            ),
            (
                LaneKind::I32,
                4,
                LaneValue::Scalar((-3_i32).encode()),
                Some(2_u64.pow(32) - 3),
            ),
            (LaneKind::I64, 8, LaneValue::Scalar(i64::MIN.encode()), None),
            (LaneKind::U8, 1, LaneValue::Scalar(255), Some(256)),
            (LaneKind::U16, 2, LaneValue::Scalar(65535), Some(65536)),
            (
                LaneKind::U32,
                4,
                LaneValue::Scalar(u32::MAX.encode()),
                Some(2_u64.pow(32)),
            ),
            (LaneKind::U64, 8, LaneValue::Scalar(u64::MAX), None),
            (
                LaneKind::F32,
                4,
                LaneValue::Scalar(0xffc01234),
                Some(2_u64.pow(32)),
            ),
            (
                LaneKind::F64,
                8,
                LaneValue::Scalar(0x80000000_00000000),
                None,
            ),
        ];
        let kinds = cases.map(|(kind, ..)| LaneLayout::Prefix(kind));
        let mut capacities = kinds.map(|_| Preserve(2));
        capacities[0] = Preserve(usize::MAX);
        let mut heap = GcHeap::new();
        let owner = heap.alloc_lane_native(TAG, (), &kinds).unwrap();
        let cancel = CancellationToken::default();
        let baseline = heap.live_bytes();
        // SAFETY: no safepoint occurs while using this freshly allocated owner.
        unsafe {
            let bytes = 2 * cases.iter().map(|case| case.1).sum::<usize>();
            assert_eq!(
                heap.lane_target_bytes::<()>(owner, TAG, None, &capacities),
                Ok(bytes)
            );
            heap.resize_lane_targets::<(), _>(owner, TAG, None, &capacities, &cancel, NO_REBUILD)
                .unwrap();
            assert_eq!(heap.live_bytes(), baseline + bytes);
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
                for (i, (kind, width, value, invalid)) in cases.into_iter().enumerate() {
                    assert_eq!(lanes.kind(i), Ok(kind));
                    assert_eq!(kind.width(), width);
                    if let Some(bits) = invalid {
                        assert_eq!(
                            lanes.push(i, LaneValue::Scalar(bits)),
                            Err(LaneError::InvalidValue)
                        );
                        assert_eq!(lanes.len(i), Ok(0));
                    }
                    lanes.push(i, value).unwrap();
                    assert_eq!(lanes.get(i, 0, None), Ok(value));
                }
            })
            .unwrap();
        }
    }

    #[test]
    fn dense_rows_validate_fields_and_index_updates_before_advancing_revision() {
        let mut heap = GcHeap::new();
        let owner = heap
            .alloc_lane_native(
                TAG,
                (),
                &[LaneKind::I32, LaneKind::U8, LaneKind::U32].map(LaneLayout::Prefix),
            )
            .unwrap();
        let first = (0, LaneValue::Scalar(11));
        let second = (1, LaneValue::Scalar(22));
        let invalid_index = Err(LaneError::Heap(GcError::InvalidIndex));
        // SAFETY: no safepoint occurs while using this freshly allocated owner.
        unsafe {
            heap.resize_lane_targets::<(), _>(
                owner,
                TAG,
                None,
                &[Preserve(2), Preserve(1), Preserve(1)],
                &CancellationToken::default(),
                NO_REBUILD,
            )
            .unwrap();
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
                assert_eq!(
                    lanes.push_row([first, (1, LaneValue::Scalar(256))]),
                    Err(LaneError::InvalidValue)
                );
                assert_eq!(lanes.push_row([first, first]), invalid_index);
                assert_eq!(
                    (lanes.len(0), lanes.len(1), lanes.revision()),
                    (Ok(0), Ok(0), 0)
                );

                lanes.push(2, LaneValue::Scalar(0)).unwrap();
                let invalid = [Some((2, 0, 3)), Some((2, 1, 9))];
                assert_eq!(
                    lanes.push_indexed_row([first, second], &invalid),
                    invalid_index
                );
                assert_eq!(lanes.revision(), 0);
                assert_eq!(lanes.get(2, 0, None), Ok(LaneValue::Scalar(0)));
                lanes
                    .push_indexed_row([first, second], &[Some((2, 0, 1))])
                    .unwrap();
                assert_eq!(
                    lanes.swap_remove_indexed_row(&[0, 1], 0, &invalid),
                    invalid_index
                );
                assert_eq!(lanes.get(2, 0, None), Ok(LaneValue::Scalar(1)));
                assert_eq!(
                    (lanes.len(0), lanes.len(1), lanes.revision()),
                    (Ok(1), Ok(1), 1)
                );
                assert_eq!(
                    lanes.push_row([(0, LaneValue::Scalar(33)), second]),
                    invalid_index
                );
                assert_eq!(
                    (lanes.len(0), lanes.len(1), lanes.revision()),
                    (Ok(1), Ok(1), 1)
                );
                assert_eq!(lanes.get(0, 0, None), Ok(first.1));
                assert_eq!(lanes.get(1, 0, None), Ok(second.1));
                lanes
                    .swap_remove_indexed_row(&[0, 1], 0, &[Some((2, 0, 0))])
                    .unwrap();
                assert_eq!(
                    (lanes.len(0), lanes.len(1), lanes.revision()),
                    (Ok(0), Ok(0), 2)
                );
                assert_eq!(lanes.get(2, 0, None), Ok(LaneValue::Scalar(0)));
            })
            .unwrap();
        }
    }

    #[test]
    fn multi_lane_resize_respects_peak_and_rolls_back_before_commit() {
        let kinds = [LaneKind::I32, LaneKind::Ref].map(LaneLayout::Prefix);
        let mut heap = GcHeap::new();
        let cancel = CancellationToken::default();
        let owner_bytes = heap.upcoming_lane_native_bytes::<u32>(&kinds).unwrap();
        let owner = heap.alloc_lane_native(TAG, 0u32, &kinds).unwrap();
        assert_eq!(heap.live_bytes(), owner_bytes);
        let child = heap.alloc_leaf(0, &[99]).unwrap();
        let roots = heap.scoped_reserve(2).unwrap();
        let old_capacity = [Preserve(2); 2];
        let new_capacity = [Preserve(8); 2];
        // SAFETY: owner and child are fresh. Protect owner in scoped roots for
        // the entire test; after ingress the lane alone protects child at GC.
        unsafe {
            heap.scoped_set(roots, owner);
            heap.scoped_set(roots + 1, child);
            heap.resize_lane_targets::<u32, _>(
                owner,
                TAG,
                None,
                &old_capacity,
                &cancel,
                NO_REBUILD,
            )
            .unwrap();
            heap.edit_lane_native::<u32, _>(owner, TAG, None, |data, mut lanes| {
                lanes.mark_structural().unwrap();
                lanes.push(0, LaneValue::Scalar(42)).unwrap();
                lanes.push(1, LaneValue::Ref(roots + 1)).unwrap();
                *data = 1;
            })
            .unwrap();
            heap.scoped_truncate(roots + 1);
            let baseline = heap.live_bytes();
            let peak_delta = 8 * (size_of::<u32>() + size_of::<GcSlot>());
            assert_eq!(
                heap.lane_target_bytes::<u32>(owner, TAG, None, &new_capacity),
                Ok(peak_delta)
            );
            heap.alloc_leaf(0, &[100]).unwrap();
            heap.max_live_bytes = baseline + peak_delta;
            assert!(heap.collection_due_for(peak_delta));
            assert_eq!(
                heap.check_allocation(peak_delta),
                Err(GcError::LimitExceeded)
            );
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), baseline);
            assert_eq!(heap.check_allocation(peak_delta), Ok(()));

            heap.fail_lane_allocation_at = Some(2);
            assert_eq!(
                heap.resize_lane_targets::<u32, _>(
                    owner,
                    TAG,
                    None,
                    &new_capacity,
                    &cancel,
                    NO_REBUILD
                ),
                Err(LaneError::Heap(GcError::AllocationFailure))
            );
            let cancelled = CancellationToken::default();
            cancelled.cancel();
            if EXECUTION_CANCELLATION {
                // Keeping existing capacity performs no work and does not poll.
                assert_eq!(
                    heap.resize_lane_targets::<u32, _>(
                        owner,
                        TAG,
                        None,
                        &old_capacity,
                        &cancelled,
                        NO_REBUILD
                    ),
                    Ok(())
                );
                assert_eq!(
                    heap.resize_lane_targets::<u32, _>(
                        owner,
                        TAG,
                        None,
                        &new_capacity,
                        &cancelled,
                        NO_REBUILD
                    ),
                    Err(LaneError::Cancelled)
                );
            }
            assert_eq!(heap.live_bytes(), baseline);
            let out = heap.scoped_reserve(1).unwrap();
            heap.read_lane_native::<u32, _>(owner, TAG, None, |data, mut lanes| {
                assert_eq!((*data, lanes.revision()), (1, 1));
                assert_eq!((lanes.len(0), lanes.len(1)), (Ok(1), Ok(1)));
                assert_eq!((lanes.capacity(0), lanes.capacity(1)), (Ok(2), Ok(2)));
                assert_eq!(lanes.get(0, 0, None), Ok(LaneValue::Scalar(42)));
                assert_eq!(lanes.get(1, 0, Some(out)), Ok(LaneValue::Ref(out)));
            })
            .unwrap();
            assert_eq!(heap.scoped_slot(out), child);
            heap.scoped_truncate(out);

            let grow = if EXECUTION_CANCELLATION {
                &cancel
            } else {
                &cancelled
            };
            heap.resize_lane_targets::<u32, _>(owner, TAG, None, &new_capacity, grow, NO_REBUILD)
                .unwrap();
            let grown = baseline + 6 * (size_of::<u32>() + size_of::<GcSlot>());
            assert_eq!(heap.live_bytes(), grown);
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), grown);
            assert_eq!(heap.scalars(child).unwrap(), [99]);
            heap.edit_lane_native::<u32, _>(owner, TAG, None, |_, mut lanes| {
                assert_eq!(lanes.revision(), 1);
                assert_eq!(lanes.get(0, 0, None), Ok(LaneValue::Scalar(42)));
                lanes.truncate(0, 0).unwrap();
                lanes.truncate(1, 0).unwrap();
            })
            .unwrap();
            assert_eq!(heap.live_bytes(), grown);
            heap.resize_lane_targets::<u32, _>(
                owner,
                TAG,
                None,
                &[Preserve(0); 2],
                &cancel,
                NO_REBUILD,
            )
            .unwrap();
            assert_eq!(heap.live_bytes(), grown - peak_delta);
            assert_eq!(heap.check_allocation(peak_delta), Ok(()));
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), owner_bytes);
            heap.scoped_truncate(roots);
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), 0);
        }
    }

    #[test]
    fn reference_prefix_hands_off_popped_edges_and_preserves_leased_literals() {
        let mut heap = GcHeap::new();
        let mut old_pool = StringLiteralPool::default();
        let literal = old_pool.intern("Alice").unwrap();
        let successor_pool = old_pool.clone();
        let owner = heap
            .alloc_lane_native(TAG, (), &[LaneLayout::Prefix(LaneKind::Ref)])
            .unwrap();
        let child = heap.alloc_leaf(0, &[7]).unwrap();
        let roots = heap.scoped_reserve(3).unwrap();
        // SAFETY: the successor pool outlives the owner and the scoped slots.
        // The owner stays rooted until final collection; child only stays live
        // while attached to its lane or the scoped handoff destination.
        unsafe {
            heap.scoped_set(roots, owner);
            heap.scoped_set(roots + 1, literal.slot());
            heap.scoped_set(roots + 2, child);
            heap.resize_lane_targets::<(), _>(
                owner,
                TAG,
                None,
                &[Preserve(16)],
                &CancellationToken::default(),
                NO_REBUILD,
            )
            .unwrap();
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
                lanes.push(0, LaneValue::Ref(roots + 1)).unwrap();
                lanes.push(0, LaneValue::Ref(roots + 2)).unwrap();
                lanes.swap(0, 0, 1).unwrap();
                // A self-edge must not alias the header loan during marking.
                lanes.push(0, LaneValue::Ref(roots)).unwrap();
            })
            .unwrap();
            let literal_slot = literal.slot();
            drop(literal);
            drop(old_pool);
            heap.scoped_truncate(roots + 1);
            let out = heap.scoped_reserve(1).unwrap();
            heap.collect(&[]).unwrap();
            heap.visit_edges(owner, &mut |refs| {
                assert_eq!(refs, [child, literal_slot, owner]);
                Ok(())
            })
            .unwrap();
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
                lanes.truncate(0, 2).unwrap();
                lanes.swap(0, 0, 1).unwrap();
                assert_eq!(lanes.pop(0, None), Err(LaneError::InvalidValue));
                assert_eq!(lanes.len(0), Ok(2));
                assert_eq!(lanes.pop(0, Some(out)), Ok(Some(LaneValue::Ref(out))));
            })
            .unwrap();
            assert_eq!(heap.scoped_slot(out), child);
            assert_eq!(heap.roots.slots().count(), 0);
            heap.collect_with_weak(&[], |marked| assert!(marked.is_marked(child)))
                .unwrap();
            assert_eq!(heap.scalars(child).unwrap(), [7]);
            heap.scoped_set(out, GcSlot::NULL);
            heap.edit_lane_native::<(), _>(owner, TAG, None, |_, mut lanes| {
                lanes.push(0, LaneValue::Ref(out)).unwrap();
                assert_eq!(
                    lanes.replace(0, 0, LaneValue::Scalar(0)),
                    Err(LaneError::InvalidValue)
                );
            })
            .unwrap();
            heap.collect_with_weak(&[], |marked| assert!(!marked.is_marked(child)))
                .unwrap();
            heap.visit_edges(owner, &mut |refs| {
                assert_eq!(refs, [literal_slot, GcSlot::NULL]);
                Ok(())
            })
            .unwrap();
            assert_eq!(heap.string(literal_slot).unwrap(), "Alice");
            heap.scoped_truncate(roots);
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), 0);
        }
        drop(successor_pool);
    }

    #[test]
    fn guard_and_type_checks_precede_access_and_unwind_releases_the_guard() {
        let mut heap = GcHeap::new();
        let owner = heap
            .alloc_lane_native(TAG, 1u32, &[LaneLayout::Prefix(LaneKind::U8)])
            .unwrap();
        let roots = heap.scoped_reserve(1).unwrap();
        // SAFETY: the rooted owner outlives all guard acquisitions, including
        // the one dropped during unwind. Checked type/tag probes use this owner.
        unsafe {
            heap.scoped_set(roots, owner);
            let invalid = Err(LaneError::Heap(GcError::InvalidSlot));
            assert_eq!(
                heap.read_lane_native::<u32, _>(owner, TAG + 1, None, |_, _| ()),
                invalid
            );
            assert_eq!(
                heap.read_lane_native::<u64, _>(owner, TAG, None, |_, _| ()),
                invalid
            );
            let closed = heap.alloc_native(TAG, 1u32).unwrap();
            assert_eq!(
                heap.read_lane_native::<u32, _>(closed, TAG, None, |_, _| ()),
                invalid
            );
            let alias = Err(LaneError::AccessConflict);
            let unwind = catch_unwind(AssertUnwindSafe(|| {
                let guard = heap
                    .enter_lane_guard::<u32>(owner, TAG, LaneGuardMode::Exclusive)
                    .unwrap();
                heap.collect(&[]).unwrap();
                assert_eq!(
                    heap.read_lane_native::<u32, _>(owner, TAG, None, |_, _| ()),
                    alias
                );
                assert_eq!(
                    heap.edit_lane_native::<u32, _>(owner, TAG, None, |_, _| ()),
                    alias
                );
                heap.edit_lane_native::<u32, _>(owner, TAG, Some(&guard), |data, _| *data = 2)
                    .unwrap();
                panic!("simulated callback unwind");
            }));
            assert_eq!(
                unwind.unwrap_err().downcast_ref::<&str>(),
                Some(&"simulated callback unwind")
            );
            let probe = heap
                .enter_lane_guard::<u32>(owner, TAG, LaneGuardMode::Probe)
                .unwrap();
            let nested = heap
                .enter_lane_guard::<u32>(owner, TAG, LaneGuardMode::Probe)
                .unwrap();
            drop(probe);
            assert_eq!(
                heap.read_lane_native::<u32, _>(owner, TAG, None, |data, _| *data),
                Ok(2)
            );
            assert_eq!(
                heap.edit_lane_native::<u32, _>(owner, TAG, Some(&nested), |_, _| ()),
                alias
            );
            drop(nested);
            assert_eq!(
                heap.edit_lane_native::<u32, _>(owner, TAG, None, |data, _| *data),
                Ok(2)
            );
        }
    }
}
