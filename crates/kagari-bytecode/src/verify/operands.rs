//! Operand roles at the original decoded ordinal, before native rewrites.
//! A local indexes the exact Value or Cell type in this function. A
//! window position takes its type from the reaching move. The checker's
//! temporary type numbers never escape verification.

use super::{
    Budget, VerifyError, allocate,
    flow::{Inputs, Step, Window},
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
    /// Missing operands retain their positions.
    pub(crate) reads: [Option<Slot>; 3],
    pub(crate) temporary: Option<Slot>,
    pub(crate) write: Option<Slot>,
    pub(crate) outgoing: Outgoing,
}

/// Only actual consumers need both absolute bases and bank counts.
/// The ordered operands use positions relative to the outgoing windows.
#[derive(Debug, Clone)]
pub(crate) struct WindowRange {
    /// Relative starts in the outgoing banks, invariant under local insertion.
    pub(super) offsets: [u16; 2],
    // None denotes consecutive roots followed by consecutive scalars.
    order: Option<usize>,
    sources: Sources,
    pub(crate) bases: [u16; 2],
    pub(crate) counts: [u16; 2],
}

#[derive(Debug, Clone, Copy)]
enum Sources {
    Run(u16),
    Mixed(usize),
}

#[derive(Debug, Clone)]
pub(crate) struct Operands {
    pub(crate) operations: Box<[Operation]>,
    windows: Box<[WindowRange]>,
    arguments: Vec<Slot>,
    // Per original reference argument, an exemplar local with exactly
    // its verified applied type. Writers can differ across predecessors.
    original_roots: Vec<u16>,
}

impl Operands {
    /// Native projection materializes the operands and may create one SSA
    /// input per use. Keep the previous expansion bound at that allocation,
    /// including runs, local ranges and rewritten group arguments. Together
    /// with the operation bound this keeps inverted read IDs disjoint.
    pub(super) fn native_ranges_fit(&self) -> bool {
        let mut remaining = 16 * 1024 * 1024 / size_of::<(u32, u32)>();
        self.operations.iter().all(|op| {
            let count = match &op.outgoing {
                Outgoing::Consume { id, .. } => self.window(*id).1.len(),
                Outgoing::LocalRefs(range) => range.len(),
                _ => return true,
            };
            let Some(left) = remaining.checked_sub(count) else {
                return false;
            };
            remaining = left;
            true
        })
    }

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
        let mut layouts = HashMap::new();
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
                    let source = |ty| types.get(&ty).copied().unwrap_or(u16::MAX);
                    let (offsets, order, sources) = match &inputs.slots {
                        Inputs::Run { first, ty, .. } => {
                            let offsets = match Slot::split(*first, outgoing_roots) {
                                Slot::Root(first) => [first, 0],
                                Slot::Scalar(first) => [0, first],
                            };
                            (offsets, None, Sources::Run(source(*ty)))
                        }
                        Inputs::Ordered { offsets, rows } => {
                            // The shared rows are immutable and borrowed by steps
                            // throughout sealing. Translate each layout only once.
                            let key = rows.as_ptr();
                            let (order, sources) = if let Some(&indices) = layouts.get(&key) {
                                indices
                            } else {
                                let indices = (arguments.len(), original_roots.len());
                                arguments
                                    .try_reserve(rows.len())
                                    .map_err(|_| VerifyError::Limit("verified arguments"))?;
                                original_roots
                                    .try_reserve(usize::from(inputs.counts[0]))
                                    .map_err(|_| VerifyError::Limit("verified root inputs"))?;
                                for &(slot, ty) in rows.iter() {
                                    if matches!(slot, Slot::Root(_)) {
                                        original_roots.push(source(ty));
                                    }
                                    arguments.push(slot);
                                }
                                layouts
                                    .try_reserve(1)
                                    .map_err(|_| VerifyError::Limit("verified layouts"))?;
                                layouts.insert(key, indices);
                                indices
                            };
                            let scalar = if inputs.counts[1] == 0 {
                                0
                            } else {
                                offsets[1] - outgoing_roots
                            };
                            (
                                [offsets[0] as u16, scalar as u16],
                                Some(order),
                                Sources::Mixed(sources),
                            )
                        }
                    };
                    let id = u32::try_from(windows.len())
                        .map_err(|_| VerifyError::Limit("verified windows"))?;
                    windows
                        .try_reserve(1)
                        .map_err(|_| VerifyError::Limit("verified windows"))?;
                    windows.push(WindowRange {
                        offsets,
                        order,
                        sources,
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
            original_roots,
        })
    }

    /// Physical VM assignment uses the original window, prior to native binding.
    pub(super) fn staging_sources(&self, id: u32) -> impl Iterator<Item = (u16, u16)> {
        let window = &self.windows[id as usize];
        (0..window.counts[0]).map(|i| {
            let source = match window.sources {
                Sources::Run(source) => source,
                Sources::Mixed(start) => self.original_roots[start + usize::from(i)],
            };
            (window.offsets[0] + i, source)
        })
    }

    pub(crate) fn window(&self, id: u32) -> (&WindowRange, impl ExactSizeIterator<Item = Slot>) {
        let window = &self.windows[id as usize];
        let [roots, scalars] = window.counts;
        let count = usize::from(roots) + usize::from(scalars);
        (
            window,
            (0..count).map(|i| window.argument(&self.arguments, i)),
        )
    }
}

impl WindowRange {
    /// Scalar positions in the current snapshot, including any inline fields
    /// introduced by native binding. Both endpoints are outgoing-bank relative.
    pub(crate) fn scalar_range(&self) -> Range<u16> {
        let start = self.offsets[1];
        start..start + self.counts[1]
    }

    /// Index a reaching move in bank order (roots, then scalars). Neither
    /// the move nor these offsets include the projection's local prefix.
    pub(super) fn staged_index(&self, slot: Slot) -> Option<usize> {
        let (bank, pos, prefix) = match slot {
            Slot::Root(pos) => (0, pos, 0),
            Slot::Scalar(pos) => (1, pos, self.counts[0]),
        };
        let index = pos.checked_sub(self.offsets[bank])?;
        (index < self.counts[bank]).then_some(usize::from(prefix) + usize::from(index))
    }

    fn argument(&self, arguments: &[Slot], i: usize) -> Slot {
        let roots = usize::from(self.counts[0]);
        let slot = match self.order {
            Some(start) => arguments[start + i],
            None if i < roots => Slot::Root(i as u16),
            None => Slot::Scalar((i - roots) as u16),
        };
        match slot {
            Slot::Root(n) => Slot::Root(self.offsets[0] + n),
            Slot::Scalar(n) => Slot::Scalar(self.offsets[1] + n),
        }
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

    /// Replace a native snapshot with its physical banks. Calls append groups
    /// after scalar arguments; mapped constructors interleave them by field.
    pub(super) fn group_window(
        &mut self,
        id: u32,
        range: Range<u16>,
        retained_roots: u16,
        locals: u16,
    ) -> u16 {
        let window = &mut self.windows[id as usize];
        let base = locals + range.start;
        // The VM's root exemplars belong to the original flow. This private
        // native copy needs only the new contiguous positions in each bank.
        debug_assert!(retained_roots <= window.counts[0]);
        if retained_roots == 0 {
            window.bases[0] = 0;
        }
        window.order = None;
        window.offsets[1] = range.start;
        window.bases[1] = base;
        window.counts = [retained_roots, range.end - range.start];
        base
    }
}
