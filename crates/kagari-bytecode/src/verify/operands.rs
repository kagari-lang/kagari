//! Operand roles at the original decoded ordinal, before native rewrites.
//! A local indexes the exact Value or Cell type in this function. A
//! window position takes its type from the reaching move. The checker's
//! temporary type numbers never escape verification.

use super::{
    Budget, VerifyError,
    flow::{Step, Window},
};
use std::ops::Range;

/// A position within the named bank. Local and outgoing positions use
/// separate origins, even when their numeric indices coincide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Slot {
    Root(u16),
    Scalar(u16),
}

impl Slot {
    fn split(index: u32, roots: u32) -> Self {
        // The verifier bounds each bank, including its window, by MAX_BANK.
        if index < roots {
            Self::Root(index as u16)
        } else {
            Self::Scalar((index - roots) as u16)
        }
    }

    pub(crate) fn scalar(self) -> Option<u32> {
        match self {
            Self::Root(_) => None,
            Self::Scalar(index) => Some(index.into()),
        }
    }
}

/// A consumer retires the entire window, even with no arguments.
/// Local array construction reads a run of roots without consuming it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outgoing {
    Unchanged,
    Move(Slot),
    /// Index into the function's verified window descriptors.
    Consume(u32),
    LocalRefs(Range<u16>),
    Clean,
}

#[derive(Debug)]
pub(crate) struct Operation {
    /// Missing operands retain their positions, e.g. an omitted lower bound.
    pub(crate) reads: [Option<Slot>; 3],
    pub(crate) temporary: Option<Slot>,
    pub(crate) write: Option<Slot>,
    pub(crate) outgoing: Outgoing,
}

/// Only actual consumers need both absolute bases and bank counts.
/// The ordered operands use positions relative to the outgoing windows.
#[derive(Debug)]
pub(crate) struct WindowRange {
    start: u32,
    pub(crate) bases: [u16; 2],
    pub(crate) counts: [u16; 2],
}

#[derive(Debug)]
pub(crate) struct Operands {
    pub(crate) operations: Box<[Operation]>,
    windows: Box<[WindowRange]>,
    arguments: Box<[Slot]>,
}

impl Operands {
    pub(super) fn seal(
        steps: &[Step],
        roots: u32,
        outgoing_roots: u32,
        budget: &Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let local = |slot| Slot::split(slot, roots);
        let mut operations = Vec::with_capacity(steps.len());
        let mut windows = Vec::new();
        let mut arguments = Vec::new();
        for step in steps {
            budget.check()?;
            let effect = &step.effect;
            let outgoing = match &effect.window {
                Window::Unchanged => Outgoing::Unchanged,
                Window::Clean(_) => Outgoing::Clean,
                Window::Move { slot, .. } => Outgoing::Move(Slot::split(*slot, outgoing_roots)),
                Window::LocalRefs(range) => {
                    Outgoing::LocalRefs(range.start as u16..range.end as u16)
                }
                Window::Consume { inputs, .. } => {
                    // The product operand budget bounds these offsets.
                    let start = arguments.len() as u32;
                    for &(slot, _) in &inputs.slots {
                        budget.check()?;
                        arguments.push(Slot::split(slot, outgoing_roots));
                    }
                    let id = windows.len() as u32;
                    windows.push(WindowRange {
                        start,
                        bases: inputs.bases,
                        counts: inputs.counts,
                    });
                    Outgoing::Consume(id)
                }
            };
            operations.push(Operation {
                reads: effect.reads.map(|read| read.map(local)),
                temporary: effect.temporary_write.map(local),
                write: effect.write.map(local),
                outgoing,
            });
        }
        Ok(Self {
            operations: operations.into_boxed_slice(),
            windows: windows.into_boxed_slice(),
            arguments: arguments.into_boxed_slice(),
        })
    }

    pub(crate) fn window(&self, id: u32) -> &WindowRange {
        &self.windows[id as usize]
    }

    /// Window arguments in declaration order, independent of move order.
    pub(crate) fn arguments(&self, index: usize) -> Option<&[Slot]> {
        let Outgoing::Consume(id) = self.operations[index].outgoing else {
            return None;
        };
        let window = self.window(id);
        let start = window.start as usize;
        let [roots, scalars] = window.counts;
        Some(&self.arguments[start..start + usize::from(roots) + usize::from(scalars)])
    }
}
