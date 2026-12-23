//! Revision-bound execution facts, computed before a verified module is sealed.
use crate::ids::{BlockId, LocalId, TempId};
use std::sync::Arc;

// Spend at most the old Vec header on the snapshot. Slots are indexed
// across the combined temporary and local domain checked by verify_frame.
const INLINE: usize = size_of::<[usize; 2]>() / size_of::<u32>();

#[derive(Debug, Clone, PartialEq, Eq)]
enum Slots {
    Inline { ids: [u32; INLINE], len: u8 },
    Sparse(Box<[u32]>),
    Dense(Box<[u64]>),
}

impl Slots {
    /// Stop counting as soon as an ID list would cost as much as the bitmap.
    fn spill<E>(
        words: &[u64],
        mut count: usize,
        next_word: usize,
        charge: impl FnOnce(usize) -> Result<(), E>,
        allocation_error: impl FnOnce() -> E,
    ) -> Result<Self, E> {
        let dense_bytes = size_of_val(words);
        for word in &words[next_word..] {
            if count >= dense_bytes / size_of::<u32>() {
                break;
            }
            count += word.count_ones() as usize;
        }
        if count >= dense_bytes / size_of::<u32>() {
            charge(dense_bytes)?;
            let mut dense = Vec::new();
            dense
                .try_reserve_exact(words.len())
                .map_err(|_| allocation_error())?;
            dense.extend_from_slice(words);
            return Ok(Self::Dense(dense.into_boxed_slice()));
        }

        charge(count * size_of::<u32>())?;
        let mut sparse = Vec::new();
        sparse
            .try_reserve_exact(count)
            .map_err(|_| allocation_error())?;
        for (index, &word) in words.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                sparse.push((index * 64) as u32 + bits.trailing_zeros());
                bits &= bits - 1;
            }
        }
        Ok(Self::Sparse(sparse.into_boxed_slice()))
    }
}

/// An immutable set of logical slots. Temporaries and locals have distinct namespaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotSet {
    slots: Slots,
    temps: usize,
    locals: usize,
}

impl SlotSet {
    pub(crate) fn empty(temps: usize, locals: usize) -> Self {
        Self {
            slots: Slots::Inline {
                ids: [0; INLINE],
                len: 0,
            },
            temps,
            locals,
        }
    }

    pub(crate) fn copy_inline(&mut self, previous: &Self) -> bool {
        if matches!(previous.slots, Slots::Inline { .. }) {
            self.slots.clone_from(&previous.slots);
            return true;
        }
        false
    }

    /// Apply the same kill or use as the dense row. On overflow the caller
    /// replaces this partial snapshot from that row.
    pub(crate) fn update_inline(&mut self, index: usize, live: bool) -> bool {
        let Slots::Inline { ids, len } = &mut self.slots else {
            return false;
        };
        let end = usize::from(*len);
        match (ids[..end].binary_search(&(index as u32)), live) {
            (Ok(pos), false) => {
                ids.copy_within(pos + 1..end, pos);
                ids[end - 1] = 0;
                *len -= 1;
            }
            (Err(pos), true) => {
                if end == INLINE {
                    return false;
                }
                ids.copy_within(pos..end, pos + 1);
                ids[pos] = index as u32;
                *len += 1;
            }
            _ => {}
        }
        true
    }

    /// Keep small sets inline. Beyond that point a full frame bitmap
    /// wins ties when each word represents two live slots on average.
    pub(crate) fn save<E>(
        &mut self,
        words: &[u64],
        charge: impl FnOnce(usize) -> Result<(), E>,
        allocation_error: impl FnOnce() -> E,
    ) -> Result<(), E> {
        let mut ids = [0; INLINE];
        let mut len = 0;
        for (index, &bits) in words.iter().enumerate() {
            let mut remaining = bits;
            while remaining != 0 {
                if len == INLINE {
                    let count = len + remaining.count_ones() as usize;
                    self.slots = Slots::spill(words, count, index + 1, charge, allocation_error)?;
                    return Ok(());
                }
                ids[len] = (index * 64) as u32 + remaining.trailing_zeros();
                len += 1;
                remaining &= remaining - 1;
            }
        }
        self.slots = Slots::Inline {
            ids,
            len: len as u8,
        };
        Ok(())
    }

    pub fn contains_temp(&self, temp: TempId) -> bool {
        temp.index() < self.temps && self.contains(temp.index())
    }

    pub fn contains_local(&self, local: LocalId) -> bool {
        local.index() < self.locals && self.contains(self.temps + local.index())
    }

    pub fn temps(&self) -> impl Iterator<Item = TempId> + '_ {
        self.indices(0, self.temps).map(TempId::new)
    }

    pub fn locals(&self) -> impl Iterator<Item = LocalId> + '_ {
        self.indices(self.temps, self.temps + self.locals)
            .map(|index| LocalId::new(index - self.temps))
    }

    fn contains(&self, index: usize) -> bool {
        match &self.slots {
            Slots::Inline { ids, len } => ids[..usize::from(*len)].contains(&(index as u32)),
            Slots::Sparse(ids) => ids.binary_search(&(index as u32)).is_ok(),
            Slots::Dense(words) => words[index / 64] & (1 << (index % 64)) != 0,
        }
    }

    fn indices(&self, start: usize, end: usize) -> impl Iterator<Item = usize> + '_ {
        let (ids, range) = match &self.slots {
            Slots::Inline { ids, len } => (&ids[..usize::from(*len)], 0..0),
            Slots::Sparse(ids) => (&ids[..], 0..0),
            Slots::Dense(_) => (&[][..], start..end),
        };
        ids.iter()
            .map(|&id| id as usize)
            .filter(move |&id| start <= id && id < end)
            .chain(range.filter(|&index| self.contains(index)))
    }

    #[cfg(debug_assertions)]
    pub(crate) fn retained_bytes(&self) -> usize {
        match &self.slots {
            Slots::Inline { .. } => 0,
            Slots::Sparse(ids) => size_of_val(&**ids),
            Slots::Dense(words) => size_of_val(&**words),
        }
    }
}

/// Borrowed roots at one program point. The mask is shared by every
/// reachable point in this function and absent for scalar-only frames.
pub struct RootSlots<'a> {
    live: &'a SlotSet,
    heap: &'a [u64],
}

impl RootSlots<'_> {
    fn heap_slot(&self, index: usize) -> bool {
        self.heap
            .get(index / 64)
            .is_some_and(|word| word & (1 << (index % 64)) != 0)
    }

    pub fn contains_temp(&self, temp: TempId) -> bool {
        self.live.contains_temp(temp) && self.heap_slot(temp.index())
    }

    pub fn contains_local(&self, local: LocalId) -> bool {
        self.live.contains_local(local) && self.heap_slot(self.live.temps + local.index())
    }

    pub fn temps(&self) -> impl Iterator<Item = TempId> + '_ {
        self.live
            .temps()
            .filter(|temp| self.heap_slot(temp.index()))
    }

    pub fn locals(&self) -> impl Iterator<Item = LocalId> + '_ {
        self.live
            .locals()
            .filter(|local| self.heap_slot(self.live.temps + local.index()))
    }
}

/// Every logical point has a GC/cancellation boundary before its operation.
/// Runtime operations additionally keep operand roots published during their calls;
/// a newly allocated result must be published before the next boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafepointKind {
    Poll,
    Runtime,
    ControlFlow,
}

/// Facts immediately before an instruction or terminator executes. A destination
/// defined by that operation is not yet available. `live` and `roots` describe
/// program demand only. `debug_available` is independent of that demand and
/// does not guarantee a physical watch location in optimized code.
#[derive(Debug, Clone)]
pub struct PointAnalysis {
    pub(crate) logical_offset: usize,

    pub(crate) live: SlotSet,
    pub(crate) heap: Option<Arc<Vec<u64>>>,
    pub(crate) debug_available: Arc<SlotSet>,
    pub(crate) safepoint: SafepointKind,
    pub(crate) tuple_field: Option<usize>,
}

impl PointAnalysis {
    /// Canonical logical offset used for cancellation and runtime error traces.
    pub fn logical_offset(&self) -> usize {
        self.logical_offset
    }

    pub fn live(&self) -> &SlotSet {
        &self.live
    }

    /// Project live slots onto the function's immutable heap-slot mask.
    pub fn roots(&self) -> RootSlots<'_> {
        RootSlots {
            live: &self.live,
            heap: self.heap.as_deref().map_or(&[], Vec::as_slice),
        }
    }

    /// Definitely initialized locals whose lexical scopes contain this point.
    /// Release verification and unreachable points expose no bindings.
    /// Temporaries are never exposed.
    pub fn debug_available(&self) -> &SlotSet {
        &self.debug_available
    }

    pub fn safepoint(&self) -> SafepointKind {
        self.safepoint
    }

    /// Exact structural field selected by a checked tuple index instruction.
    pub fn tuple_field(&self) -> Option<usize> {
        self.tuple_field
    }
}

#[derive(Debug, Clone)]
pub struct BlockAnalysis {
    pub(crate) reachable: bool,
    // Instructions in source order, followed by the terminator.
    pub(crate) points: Vec<PointAnalysis>,
}

impl BlockAnalysis {
    pub fn start_offset(&self) -> usize {
        self.points[0].logical_offset
    }

    pub fn reachable(&self) -> bool {
        self.reachable
    }

    pub fn instruction(&self, index: usize) -> Option<&PointAnalysis> {
        self.points.get(..self.points.len() - 1)?.get(index)
    }

    pub fn terminator(&self) -> &PointAnalysis {
        self.points.last().expect("verified block has a terminator")
    }
}

#[derive(Debug, Clone)]
pub struct FunctionAnalysis {
    pub(crate) blocks: Vec<BlockAnalysis>,
}

impl FunctionAnalysis {
    pub fn block(&self, id: BlockId) -> Option<&BlockAnalysis> {
        self.blocks.get(id.index())
    }
}
