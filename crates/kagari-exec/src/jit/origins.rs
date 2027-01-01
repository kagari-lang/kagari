//! Sparse final machine ranges owned by one JIT image. Addresses identify
//! locations only while the caller holds the corresponding code lease.
use super::{JitImage, JitTrap};
use std::iter;

/// Physical code emitted for a single verified body. A worker implements
/// part of its enclosing computation without another logical frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Part {
    Entry,
    Core,
    Adapter,
    Worker,
}

/// A transition in the enclosing function's defining image. Word PCs name
/// verified instruction starts. An adapter has no script call of its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transition {
    Adapter,
    Private(u32),
    Call(u32),
    Effect(u32),
    Poll(u32),
    ForLoopBackEdge(u32),
}

/// Exact offset following a machine call, measured from its function start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReturnSite {
    pub offset: u32,
    pub transition: Transition,
    pub map: StackMap,
}

/// A 31-bit word mask or an index into the owning function's wide pool.
/// Missing evidence (polls only) is distinct from an explicit empty map.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StackMap(u32);

const WORD: u32 = size_of::<u64>() as u32;
const WIDE: u32 = 1 << 31;

impl StackMap {
    pub const NONE: Self = Self(u32::MAX);
    pub const EMPTY: Self = Self(0);

    /// Append a checked list only when it cannot fit in the inline mask.
    pub fn encode(offsets: &[u32], pool: &mut Vec<u32>) -> Option<Self> {
        if offsets.windows(2).any(|p| p[0] >= p[1])
            || offsets.iter().any(|n| !n.is_multiple_of(WORD))
        {
            return None;
        }
        if offsets.last().is_none_or(|&n| n < 31 * WORD) {
            return Some(Self(
                offsets.iter().fold(0, |mask, n| mask | (1 << (n / WORD))),
            ));
        }
        let index = u32::try_from(pool.len()).ok()?;
        let count = u32::try_from(offsets.len()).ok()?;
        if index >= WIDE - 1 {
            return None;
        }
        pool.try_reserve(offsets.len().checked_add(1)?).ok()?;
        pool.push(count);
        pool.extend_from_slice(offsets);
        Some(Self(WIDE | index))
    }

    /// Decode physical byte offsets. The loader additionally checks the
    /// complete pool, frame extent, order and disjointness before use.
    pub fn offsets(self, pool: &[u32]) -> Option<impl Iterator<Item = u32> + Clone + '_> {
        if self == Self::NONE {
            return None;
        }
        let (mut bits, wide) = if self.0 & WIDE == 0 {
            (self.0, &[][..])
        } else {
            let index = (self.0 & !WIDE) as usize;
            let (&count, rest) = pool.get(index..)?.split_first()?;
            let offsets = rest.get(..count as usize)?;
            if offsets.last().is_none_or(|&n| n < 31 * WORD) {
                return None;
            }
            (0, offsets)
        };
        let inline = iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let offset = bits.trailing_zeros() * WORD;
            bits &= bits - 1;
            Some(offset)
        });
        Some(inline.chain(wide.iter().copied()))
    }
}

/// A verified instruction start in the defining image. An inline caller
/// names the call that introduced this body, in the same position table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub body: u32,
    pub word: u32,
    pub caller: Option<u32>,
}

/// Final machine bytes attributed to a particular checked exit. The
/// exclusive end and start are relative to the owning function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultRange {
    pub start: u32,
    pub end: u32,
    pub trap: JitTrap,
    pub position: u32,
}

/// One final function extent, excluding other entries, padding and veneers.
#[derive(Debug)]
pub struct Function {
    pub start: usize,
    pub bytes: u32,
    /// Compilation-local index, including private copies.
    pub body: u32,
    /// Adopted body address from `JitBody::runtime_origin` for this definition.
    pub runtime_body: u32,
    pub part: Part,
    pub returns: Box<[ReturnSite]>,
    /// Distances in bytes. The span locates homes, not the admission bound.
    pub frame_span: u32,
    pub tail_slot: Option<u32>,
    /// Count-prefixed lists of byte offsets for maps beyond word 30.
    pub wide_roots: Box<[u32]>,
    pub faults: Box<[FaultRange]>,
    pub positions: Box<[Position]>,
}

impl Function {
    /// Verify all home coordinates once at the image boundary. Consume
    /// each wide record in site order so no site can point inside another.
    pub fn valid_stack_maps(&self) -> bool {
        let valid = |n: u32| n.is_multiple_of(WORD) && n < self.frame_span;
        if (self.part == Part::Adapter && self.returns.is_empty())
            || !self.frame_span.is_multiple_of(WORD)
            || self.tail_slot.is_some_and(|n| !valid(n))
        {
            return false;
        }
        let mut previous = 0;
        let mut cursor = 0;
        for site in &self.returns {
            if (self.part == Part::Adapter) != (site.transition == Transition::Adapter)
                || site.offset <= previous
                || site.offset > self.bytes
            {
                return false;
            }
            previous = site.offset;
            match site.transition {
                Transition::Poll(_) | Transition::ForLoopBackEdge(_) => {
                    if site.map != StackMap::NONE {
                        return false;
                    }
                    continue;
                }
                Transition::Call(_) | Transition::Effect(_) | Transition::Adapter
                    if site.map != StackMap::EMPTY =>
                {
                    return false;
                }
                _ => {}
            }
            let Some(roots) = site.map.offsets(&self.wide_roots) else {
                return false;
            };
            if site.map.0 & WIDE != 0 {
                if (site.map.0 & !WIDE) as usize != cursor {
                    return false;
                }
                // offsets checked that the complete record fits the slice.
                cursor += 1 + self.wide_roots[cursor] as usize;
            }
            let mut last = None;
            for root in roots {
                if !valid(root) || Some(root) == self.tail_slot || last.is_some_and(|n| n >= root) {
                    return false;
                }
                last = Some(root);
            }
        }
        cursor == self.wide_roots.len()
    }
}

impl JitImage {
    /// Attach emitted functions to their immutable owner.
    ///
    /// # Safety
    /// Each extent must describe distinct live code in this image. The
    /// sorted return offsets and their origins must belong to that exact
    /// definition, including when several definitions share a body. Each
    /// adapter, private call, call and effect needs a sorted, exact stack map
    /// covering initialized live roots and any dynamic tail-elision flag.
    /// Fault ranges must be sorted and disjoint. Each position chain
    /// must end at the physical owner and use strictly earlier callers.
    pub unsafe fn with_functions(mut self, mut functions: Vec<Function>) -> Self {
        functions.sort_unstable_by_key(|f| f.start);
        self.functions = functions.into_boxed_slice();
        self
    }

    /// Exact emitted ranges in address order. Standalone entries and
    /// mounted products without final link metadata have no ranges.
    pub fn functions(&self) -> &[Function] {
        &self.functions
    }

    /// Find the containing half-open range for an instruction address.
    pub fn instruction_owner(&self, pc: usize) -> Option<&Function> {
        let end = self.functions.partition_point(|f| f.start <= pc);
        let function = self.functions.get(end.checked_sub(1)?)?;
        (pc - function.start < function.bytes as usize).then_some(function)
    }

    /// Resolve a fault guard or status instruction, innermost word first.
    /// Only attributed bytes have a path. No registers or stack are read.
    pub fn fault_path(&self, pc: usize) -> Option<(JitTrap, impl Iterator<Item = &Position>)> {
        let owner = self.instruction_owner(pc)?;
        let offset = (pc - owner.start) as u32;
        let end = owner.faults.partition_point(|range| range.start <= offset);
        let range = owner.faults.get(end.checked_sub(1)?)?;
        if offset >= range.end {
            return None;
        }
        let first = owner.positions.get(range.position as usize)?;
        let path = iter::successors(Some(first), |at| owner.positions.get(at.caller? as usize));
        Some((range.trap, path))
    }

    /// Look up an exact return address. The preceding byte identifies
    /// the caller even when the next function starts at the return PC.
    /// Neither x86-64 nor AArch64 needs a guessed instruction length.
    pub fn return_site(&self, pc: usize) -> Option<(&Function, &ReturnSite)> {
        let owner = self.instruction_owner(pc.checked_sub(1)?)?;
        let offset = (pc - owner.start) as u32;
        let index = owner
            .returns
            .binary_search_by_key(&offset, |s| s.offset)
            .ok()?;
        Some((owner, &owner.returns[index]))
    }
}
