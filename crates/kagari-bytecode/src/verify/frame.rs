//! Map verified logical operand roles to the installed VM's bank offsets.
//! Compact positions are still used at heap and C boundaries. A logical
//! reference with a component home uses its Compact cell only during that
//! conversion. No alternate executable or call signature is prepared.
use super::{
    VerifiedCompactProgram,
    groups::Action,
    layout::EnumStorage,
    operands::{Outgoing, Slot},
    roots,
};
use crate::word::{AggregateMember, Opcode, Operands};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::representation::SlotType,
    ids::FunctionRef,
    layout::frame::{Layout, Layouts, Offset, Width},
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

/// A fully private integer range uses the VM's existing bound pair;
/// other component homes follow the Compact banks in local order.
#[derive(Debug)]
pub struct Home {
    pub start: Offset,
    pub layout: Arc<Layout>,
}

#[derive(Clone, Copy, Debug)]
pub struct Stage {
    pub start: Offset,
    pub capacity: Width,
}

#[derive(Clone, Copy, Debug)]
pub struct Input {
    /// Absolute Compact position, including the local prefix.
    pub cell: u16,
    /// The home owning the verified component layout for this position.
    pub layout: u16,
}

/// Copy a whole member relative to its source home. The destination
/// already names a Compact slot or a verified component home.
#[derive(Clone, Copy, Debug)]
pub struct Projection {
    pub first: Width,
    pub width: Width,
}

/// Residual conversions at managed operations. Member ordinals are
/// captured here before heap offsets replace the original selectors.
#[derive(Debug, Default)]
pub struct Access {
    pub inputs: Box<[Input]>,
    pub output: Option<u16>,
    pub case: u16,
    pub consumes: bool,
    /// Pre-resolved static coordinates for an aggregate projection.
    pub projection: Option<Projection>,
    /// The untraced operand or result occupies this contiguous run.
    /// Only a compatible physical store may use the run directly.
    pub scalars: Option<Range<u32>>,
}

#[derive(Debug)]
pub struct Frame {
    pub extent: [usize; 2],
    pub locals: Offset,
    pub inputs: Box<[u16]>,
    homes: Box<[Option<Home>]>,
    stages: Box<[Stage]>,
    sites: Box<[Sites]>,
    accesses: Box<[Access]>,
}

/// Access rows are in instruction order. Each group of 32 ordinals
/// records how many rows precede it and which positions have a row.
#[derive(Debug, Default)]
struct Sites {
    first: u32,
    present: u32,
}

impl Sites {
    #[inline]
    fn index(&self, ordinal: usize) -> Option<usize> {
        let bit = 1 << (ordinal % 32);
        (self.present & bit != 0)
            .then(|| (self.first + (self.present & (bit - 1)).count_ones()) as usize)
    }

    fn insert(&mut self, ordinal: usize, index: usize) {
        if self.present == 0 {
            // There is at most one access per bounded Compact word.
            self.first = index as u32;
        }
        self.present |= 1 << (ordinal % 32);
    }
}

impl Frame {
    pub fn local_count(&self) -> usize {
        self.homes.len()
    }

    #[inline]
    pub fn home(&self, local: usize) -> Option<&Home> {
        self.homes.get(local)?.as_ref()
    }

    #[inline]
    pub fn stage(&self, cell: usize) -> Stage {
        self.stages[cell - self.homes.len()]
    }

    pub fn source(&self, input: Input) -> (Offset, &Layout) {
        let local = self
            .home(usize::from(input.layout))
            .expect("verified component");
        let start = if usize::from(input.cell) < self.homes.len() {
            local.start
        } else {
            self.stage(usize::from(input.cell)).start
        };
        (start, &local.layout)
    }

    pub fn root_homes(&self) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        self.homes.iter().enumerate().filter_map(|(slot, home)| {
            let h = home.as_ref()?;
            let start = h.start.roots;
            let end = start + usize::from(h.layout.width.roots);
            (end != start).then_some((slot, start..end))
        })
    }

    #[inline]
    pub fn access(&self, ordinal: usize) -> Option<&Access> {
        Some(&self.accesses[self.sites.get(ordinal / 32)?.index(ordinal)?])
    }
}

pub(super) fn prepare(
    product: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<HashMap<FunctionRef, Box<Frame>>, Cancelled> {
    let mut single = HashSet::new();
    for (ty, &storage) in &product.enum_storage {
        cancel.check()?;
        if storage != EnumStorage::Boxed {
            single.insert(ty.clone());
        }
    }
    let types = Layouts::derive(&product.applications, &single, cancel)?;
    let mut frames = HashMap::new();
    for (i, body) in product.program.functions.iter().enumerate() {
        cancel.check()?;
        let id = FunctionRef::new(i);
        // VM homes follow the VM window, not the native projection's
        // expanded scalar parameters and grouped outgoing arguments.
        let iteration = product.iterations.get(&id);
        let cursors = iteration.map_or(0, |p| p.locals().len());
        let mut next = Offset {
            roots: body.refs.len() + usize::from(body.max_out_refs),
            scalars: body.scalars.len() + cursors + usize::from(body.max_out_scalars),
        };
        let mut bounds = iteration
            .map(|plan| plan.bound_homes(&product.decoded[i], body.refs.len(), cancel))
            .transpose()?;
        let mut homes = Vec::new();
        let mut inputs = Vec::new();
        for (slot, ty) in body.refs.iter().enumerate() {
            cancel.check()?;
            if let SlotType::Value(ty) = ty
                && let Some(layout) = types.get(ty)
            {
                if slot < product.flow[i].inputs[0] as usize {
                    inputs.push(slot as u16);
                    if let Some(bounds) = &mut bounds {
                        bounds[slot] = None;
                    }
                }
                homes.resize_with(slot, || None);
                homes.push(Some(Home {
                    start: if bounds.is_some() {
                        Offset::default()
                    } else {
                        next.reserve(layout.width)
                    },
                    layout: Arc::clone(layout),
                }));
            }
        }
        if homes.is_empty() {
            continue;
        }
        homes.resize_with(body.refs.len(), || None);
        let roles = &product.flow[i].operands.operations;
        let mut needs_frame = iteration.is_none() || !inputs.is_empty();
        let mut capacities = vec![Width::default(); usize::from(body.max_out_refs)];
        for role in roles {
            cancel.check()?;
            // Verified reads require an input or a reaching definition.
            // Iteration excludes watched slots and removes only private
            // writes. Any remaining writer needs an independent home.
            if let Some(bounds) = &mut bounds {
                for slot in roots::writes(role) {
                    needs_frame |= homes[slot].is_some();
                    bounds[slot] = None;
                }
            }
            if let Outgoing::Move(Slot::Root(index)) = role.outgoing
                && let Some(Slot::Root(src)) = role.reads[0]
                && let Some(home) = &homes[usize::from(src)]
            {
                needs_frame = true;
                let capacity = &mut capacities[usize::from(index)];
                *capacity = capacity.union(home.layout.width);
            }
        }
        // With no surviving component definition or staged source there is
        // no consumer even for a layout exemplar. Cursor storage is already
        // part of the ordinary VM extent, independent of the component map.

        if !needs_frame {
            continue;
        }
        if let Some(bounds) = bounds {
            for (home, first) in homes.iter_mut().zip(bounds) {
                cancel.check()?;
                let Some(home) = home else { continue };
                // Keep the layout descriptor: a staged argument of this
                // exact type may use it as its exemplar, even when the
                // actual source is a different local. Only storage is shared.
                home.start = if let Some(first) = first {
                    Offset {
                        scalars: first as usize,
                        ..next
                    }
                } else {
                    next.reserve(home.layout.width)
                };
            }
        }
        let locals = next;
        let mut stages = Vec::with_capacity(capacities.len());
        for capacity in capacities {
            cancel.check()?;
            stages.push(Stage {
                start: next.reserve(capacity),
                capacity,
            });
        }
        let mut frame = Frame {
            extent: [next.roots, next.scalars],
            locals,
            inputs: inputs.into(),
            homes: homes.into(),
            stages: stages.into(),
            sites: Box::default(),
            accesses: Box::default(),
        };
        frame.bind(product, i, cancel)?;
        frames.insert(id, Box::new(frame));
    }
    Ok(frames)
}

impl Frame {
    fn scalar_run(
        &self,
        inputs: &[Input],
        output: Option<u16>,
        cancel: &CancellationToken,
    ) -> Result<Option<Range<u32>>, Cancelled> {
        let span = |start: Offset, width: Width| {
            (width.roots == 0).then_some(start.scalars as u32..start.plus(width).scalars as u32)
        };
        if let Some(dst) = output {
            let home = self.home(usize::from(dst)).expect("component output");
            return Ok(if inputs.is_empty() {
                span(home.start, home.layout.width)
            } else {
                None
            });
        }
        let mut range: Option<Range<u32>> = None;
        for &input in inputs {
            cancel.check()?;
            let (start, layout) = self.source(input);
            let Some(next) = span(start, layout.width) else {
                return Ok(None);
            };
            if let Some(run) = &mut range {
                if run.end != next.start {
                    return Ok(None);
                }
                run.end = next.end;
            } else {
                range = Some(next);
            }
        }
        Ok(range)
    }

    fn bind(
        &mut self,
        product: &VerifiedCompactProgram,
        i: usize,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let flow = &product.flow[i];
        let mut sites = Vec::new();

        let id = FunctionRef::new(i);
        let iteration = product.iterations.get(&id);
        let storage = product.groups.get(&id);
        let mut accesses = Vec::new();
        for (ordinal, (op, role)) in product.decoded[i]
            .iter()
            .zip(&flow.operands.operations)
            .enumerate()
        {
            cancel.check()?;
            // Private bounds and protocol operations have no VM component
            // accesses, even when another lifetime uses the same typed home.
            if iteration.is_some_and(|plan| plan.action(ordinal).is_some()) {
                continue;
            }
            let mut inputs = Vec::new();
            if let Outgoing::Consume { id, .. } = role.outgoing {
                // Exact closure bodies share the creator's selected capture
                // layout. Leave compatible suffixes in their rooted stages.
                let captures = match op.operands {
                    Operands::MakeClosure { target, .. } => product
                        .groups(FunctionRef::new(target as usize))
                        .filter(|group| group.capture_at().is_some())
                        .map_or(&[][..], |group| group.incoming()),
                    _ => &[],
                };
                let prefix = usize::from(flow.operands.window(id).0.counts[0]) - captures.len();
                for (i, (slot, layout)) in flow.operands.staging_sources(id).enumerate() {
                    cancel.check()?;
                    if let Some(home) = self.home(usize::from(layout))
                        && (i < prefix || home.layout.transport != Some(captures[i - prefix]))
                    {
                        inputs.push(Input {
                            cell: (self.homes.len() + usize::from(slot)) as u16,
                            layout,
                        });
                    }
                }
            }
            // A move or return addresses the local directly. A scalar cell
            // shares the ordinary scalar tail operation.
            if matches!(
                op.opcode,
                Opcode::MoveRef | Opcode::MoveToOutRef | Opcode::ReturnRef
            ) || matches!(
                storage.and_then(|p| p.action(ordinal)),
                Some(Action::Cell { .. })
            ) {
                continue;
            }
            let mut local = |slot| {
                if self.home(usize::from(slot)).is_some() && !inputs.iter().any(|x| x.cell == slot)
                {
                    inputs.push(Input {
                        cell: slot,
                        layout: slot,
                    });
                }
            };
            for slot in role.reads.iter().flatten() {
                if let Slot::Root(slot) = *slot {
                    local(slot);
                }
            }
            if let Outgoing::LocalRefs(range) = &role.outgoing {
                for slot in range.clone() {
                    cancel.check()?;
                    if self.home(usize::from(slot)).is_some() {
                        inputs.push(Input {
                            cell: slot,
                            layout: slot,
                        });
                    }
                }
            }
            let output = match role.write {
                Some(Slot::Root(n)) if self.home(usize::from(n)).is_some() => Some(n),
                _ => None,
            };
            let (case, field) = match op.operands {
                Operands::Construct {
                    variant: Some(tag), ..
                }
                | Operands::AggregateRead {
                    member: AggregateMember::Variant(tag),
                    ..
                } => (tag, None),
                Operands::AggregateRead {
                    member: AggregateMember::Payload { variant, field },
                    ..
                } => (variant, Some(field)),
                Operands::TupleField { field, .. }
                | Operands::AggregateRead {
                    member: AggregateMember::Field(field),
                    ..
                } => (0, Some(field)),
                _ => (0, None),
            };
            let projection = field.and_then(|index| {
                let Slot::Root(src) = role.reads[0]? else {
                    return None;
                };
                let home = self.home(usize::from(src))?;
                let member = home.layout.case(case as u16)?.fields.get(index as usize)?;
                Some(Projection {
                    first: member.first,
                    width: member.part.width(),
                })
            });
            let consumes = matches!(role.outgoing, Outgoing::Consume { .. });
            if inputs.is_empty()
                && output.is_none()
                && !(consumes && self.extent[0] > self.locals.roots)
            {
                continue;
            }
            if sites.len() <= ordinal / 32 {
                sites.resize_with(ordinal / 32 + 1, Sites::default);
            }
            sites[ordinal / 32].insert(ordinal, accesses.len());
            accesses.push(Access {
                scalars: self.scalar_run(&inputs, output, cancel)?,
                inputs: inputs.into(),
                output,
                case: case as u16,
                consumes,
                projection,
            });
        }
        self.sites = sites.into();
        self.accesses = accesses.into();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Sites;

    #[test]
    fn site_rank_crosses_dense_empty_and_partial_blocks() {
        let mut sites: [Sites; 4] = Default::default();
        let rows: Vec<_> = (0..32).chain([32, 47, 63, 96, 99]).collect();
        for (index, &ordinal) in rows.iter().enumerate() {
            sites[ordinal / 32].insert(ordinal, index);
        }
        for ordinal in 0..100 {
            assert_eq!(
                sites[ordinal / 32].index(ordinal),
                rows.iter().position(|&row| row == ordinal)
            );
        }
    }
}
