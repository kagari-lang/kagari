//! Sparse final machine ranges owned by one JIT image. Addresses identify
//! locations only while the caller holds the corresponding code lease.
use super::{JitImage, ScalarTrap};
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
    Finish(u32),
    Effect(u32),
    Poll(u32),
    ForLoopBackEdge(u32),
}

/// Exact offset following a machine call, measured from its function start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReturnSite {
    pub offset: u32,
    pub transition: Transition,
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
    pub trap: ScalarTrap,
    pub position: u32,
}

/// One final function extent, excluding other entries, padding and veneers.
#[derive(Debug)]
pub struct Function {
    pub start: usize,
    pub bytes: u32,
    pub body: u32,
    pub part: Part,
    pub returns: Box<[ReturnSite]>,
    pub faults: Box<[FaultRange]>,
    pub positions: Box<[Position]>,
}

impl JitImage {
    /// Attach emitted functions to their immutable owner.
    ///
    /// # Safety
    /// Each extent must describe distinct live code in this image. The
    /// sorted return offsets and their origins must belong to that exact
    /// definition, including when several definitions share a body.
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
    pub fn fault_path(&self, pc: usize) -> Option<(ScalarTrap, impl Iterator<Item = &Position>)> {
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
    pub fn return_site(&self, pc: usize) -> Option<(&Function, Transition)> {
        let owner = self.instruction_owner(pc.checked_sub(1)?)?;
        let offset = (pc - owner.start) as u32;
        let index = owner
            .returns
            .binary_search_by_key(&offset, |s| s.offset)
            .ok()?;
        Some((owner, owner.returns[index].transition))
    }
}
