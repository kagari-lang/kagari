//! Operand roles at the original decoded ordinal, before native rewrites.
//! A local indexes the exact Value or Cell type in this function. A
//! window position takes its type from the reaching move. The checker's
//! temporary type numbers never escape verification.

use super::{
    Budget, VerifyError, allocate,
    flow::{Step, Window},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::{collections::HashMap, ops::Range};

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
}

/// A consumer retires the entire window, even with no arguments.
/// Local array construction reads a run of roots without consuming it.
#[derive(Debug, PartialEq, Eq, Clone)]
pub(crate) enum Outgoing {
    Unchanged,
    Move(Slot),
    /// Window descriptor and receiver adjustment for this exact consumer.
    Consume {
        id: u32,
        ancestor: u16,
    },
    LocalRefs(Range<u16>),
    Clean,
}

#[derive(Debug, Clone)]
pub(crate) struct Operation {
    /// Missing operands retain their positions, e.g. an omitted lower bound.
    pub(crate) reads: [Option<Slot>; 3],
    pub(crate) temporary: Option<Slot>,
    pub(crate) write: Option<Slot>,
    pub(crate) outgoing: Outgoing,
}

/// Only actual consumers need both absolute bases and bank counts.
/// The ordered operands use positions relative to the outgoing windows.
#[derive(Debug, Clone)]
pub(crate) struct WindowRange {
    start: u32,
    first_root: u32,
    pub(crate) bases: [u16; 2],
    pub(crate) counts: [u16; 2],
}

#[derive(Debug, Clone)]
pub(crate) struct Operands {
    pub(crate) operations: Box<[Operation]>,
    windows: Box<[WindowRange]>,
    arguments: Vec<Slot>,
    // Per original reference argument, an exemplar local with exactly
    // its verified applied type. Writers can differ across predecessors.
    original_roots: Box<[(u16, u16)]>,
}

impl Operands {
    /// Insert private scalar locals before the outgoing bank. Staged slot
    /// numbers are already relative. Only nonempty absolute bases move.
    pub(super) fn shift_scalars(
        &mut self,
        extra: u16,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for window in &mut self.windows {
            cancel.check()?;
            if window.counts[1] != 0 {
                window.bases[1] += extra;
            }
        }
        Ok(())
    }

    pub(super) fn seal(
        steps: &[Step],
        roots: u32,
        outgoing_roots: u32,
        budget: &Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let local = |slot| Slot::split(slot, roots);
        let mut operations = allocate(steps.len(), "verified operands")?;
        let mut windows = Vec::new();
        let mut arguments = Vec::new();
        let mut types = HashMap::new();
        if outgoing_roots != 0 {
            for step in steps {
                budget.check()?;
                if let Window::Move {
                    reference: true,
                    ty,
                    ..
                } = step.effect.window
                {
                    let local = step.effect.reads[0].expect("verified staging source");
                    types.insert(ty, local as u16);
                }
            }
        }
        let mut original_roots = Vec::new();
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
                    let first_root = original_roots.len() as u32;
                    for &(slot, ty) in &inputs.slots {
                        budget.check()?;
                        let arg = Slot::split(slot, outgoing_roots);
                        if let Slot::Root(index) = arg {
                            // Unreachable instructions may have no writer.
                            let local = types.get(&ty).copied().unwrap_or(u16::MAX);
                            original_roots.push((index, local));
                        }
                        arguments.push(arg);
                    }
                    let id = windows.len() as u32;
                    windows.push(WindowRange {
                        start,
                        first_root,
                        bases: inputs.bases,
                        counts: inputs.counts,
                    });
                    Outgoing::Consume {
                        id,
                        ancestor: inputs.ancestor,
                    }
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
            arguments,
            original_roots: original_roots.into(),
        })
    }

    /// Physical VM assignment uses the original window, prior to native binding.
    pub(super) fn staging_sources(&self, id: u32) -> &[(u16, u16)] {
        let window = &self.windows[id as usize];
        let start = window.first_root as usize;
        &self.original_roots[start..start + usize::from(window.counts[0])]
    }

    /// The verified layout and declaration-ordered arguments of one
    /// consumer. Both refer to the same entry in this function.
    pub(crate) fn window(&self, id: u32) -> (&WindowRange, &[Slot]) {
        let window = &self.windows[id as usize];
        let start = window.start as usize;
        let [roots, scalars] = window.counts;
        let end = start + usize::from(roots) + usize::from(scalars);
        (window, &self.arguments[start..end])
    }
}

impl Operands {
    /// Shift local coordinates independently of outgoing positions. The latter
    /// stay relative until a call consumes its window.
    pub(super) fn insert_params(
        &mut self,
        from: u16,
        extra: u16,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for op in &mut self.operations {
            cancel.check()?;
            for slot in op
                .reads
                .iter_mut()
                .chain([&mut op.temporary, &mut op.write])
                .flatten()
            {
                if let Slot::Scalar(s) = slot
                    && *s >= from
                {
                    *s += extra;
                }
            }
        }
        Ok(())
    }

    /// Append scalar groups after retaining the requested root prefix.
    /// Ordinary scalar arguments precede groups in original reference order.
    pub(super) fn group_window(
        &mut self,
        id: u32,
        range: Range<u16>,
        retained_roots: u16,
        locals: u16,
        cancel: &CancellationToken,
    ) -> Result<u16, Cancelled> {
        let window = &mut self.windows[id as usize];
        let count = range.end - range.start;
        let base = locals + range.start;
        let original = window.start as usize;
        let size = usize::from(window.counts[0]) + usize::from(window.counts[1]);
        window.start = self.arguments.len() as u32;
        if retained_roots > 0 {
            let mut remaining = retained_roots;
            for i in original..original + size {
                cancel.check()?;
                if let slot @ Slot::Root(_) = self.arguments[i] {
                    self.arguments.push(slot);
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
            }
            debug_assert_eq!(remaining, 0);
        } else {
            window.bases[0] = 0;
        }
        window.counts[0] = retained_roots;
        window.bases[1] = base;
        window.counts[1] = count;
        for slot in range {
            cancel.check()?;
            self.arguments.push(Slot::Scalar(slot));
        }
        Ok(base)
    }
}
