//! Managed memory optimization on the checked SSA graph. Reuse scalar
//! components, never the address of a heap object. Every read is dominated
//! by its replacement and every path from that value is checked for writes.
mod effects;
mod loops;

use self::effects::{Effects, Words};
use super::{Binding, Budget, Dominance, EditCost, Graph, check_cancel, footprint};
use crate::diagnostic::BackendCompileError as Error;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    jit::{
        BlockParams, ConstructorKind, FieldLayout, FieldShape, Home, JitBody, JitInstruction as Op,
        Transfer,
    },
    layout::transport::ScalarGroup,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

#[derive(Clone, Copy)]
struct Field {
    root: u32,
    layout: FieldLayout,
    words: Words,
    values: ScalarGroup<u32>,
    store: bool,
}

#[derive(Default)]
struct Changes {
    copies: BTreeMap<(usize, usize), ScalarGroup<u32>>,
    moves: Vec<loops::Move>,
    bound: Vec<usize>,
    growth: usize,
}

struct Search<'a> {
    body: &'a JitBody,
    dom: &'a Dominance,
    effects: &'a Effects,
    aliases: Vec<u32>,
    fresh: BTreeSet<u32>,
    budget: &'a mut Budget,
    cancel: &'a CancellationToken,
}

impl Search<'_> {
    fn identify(&mut self) -> Result<(), Error> {
        let ty = |id| self.body.root_type(id);
        let n = self.body.ssa.homes.len();
        self.budget.spend(n, n * 4)?;
        self.aliases = (0..n as u32).collect();
        for &block in &self.dom.order {
            for op in &self.body.blocks[block].instructions {
                check_cancel(self.cancel)?;
                self.budget.spend(1, 0)?;
                let site = match *op {
                    Op::CopyRoot { dst, src } if ty(dst).is_some() && ty(dst) == ty(src) => {
                        self.aliases[dst as usize] = self.aliases[src as usize];
                        continue;
                    }
                    Op::Construct(site) => site,
                    Op::Allocate(ref plan) => plan.site,
                    _ => continue,
                };
                if matches!(
                    site.kind,
                    ConstructorKind::Struct
                        | ConstructorKind::MappedStruct
                        | ConstructorKind::Tuple
                ) {
                    self.budget.spend(1, 48)?;
                    self.fresh.insert(site.dst);
                }
            }
        }
        Ok(())
    }

    fn field(&self, op: &Op) -> Option<Field> {
        let Op::Field {
            receiver,
            layout,
            transfer,
            ..
        } = *op
        else {
            return None;
        };
        if matches!(layout.shape, FieldShape::Variant(_)) {
            return None;
        }
        layout.word(transfer)?;
        let (values, store) = match transfer {
            Transfer::ReadScalar(dst) => (ScalarGroup::One([dst]), false),
            Transfer::ReadGroup(group) => (group, false),
            Transfer::WriteScalar(src) => (ScalarGroup::One([src]), true),
            Transfer::WriteGroup(group) => (group, true),
            _ => return None,
        };
        Some(Field {
            root: self.aliases[receiver as usize],
            layout,
            words: Words::field(layout, transfer),
            values,
            store,
        })
    }

    fn disjoint(&self, x: u32, y: u32) -> bool {
        let ingress = |id: u32| (id as usize) < self.body.param_count + self.body.ref_count;
        x != y
            && (self.fresh.contains(&x) && (ingress(y) || self.fresh.contains(&y))
                || self.fresh.contains(&y) && ingress(x))
    }

    fn kills(&mut self, op: &Op, field: Field, bound: &mut Vec<usize>) -> Result<bool, Error> {
        if field.layout.shape.stable() {
            return Ok(false);
        }
        if let Op::Field { receiver, .. } = *op
            && self.disjoint(self.aliases[receiver as usize], field.root)
        {
            return Ok(false);
        }
        self.effects.clobbers(op, field.words, bound, self.budget)
    }

    /// Walk predecessors until the same dominating load or store has
    /// been reached along every incoming path. On a loop revisit scan
    /// the entire block, including the suffix after the original use.
    fn reaching(
        &mut self,
        at: (usize, usize),
        field: Field,
        edits: &mut Changes,
    ) -> Result<Option<ScalarGroup<u32>>, Error> {
        let mut pending = vec![at];
        let mut seen = BTreeSet::new();
        let mut source = None;
        let mut bound = Vec::new();
        'walk: while let Some((block, end)) = pending.pop() {
            check_cancel(self.cancel)?;
            let dominates = self.dom.dominates(block, at.0);
            for (i, op) in self.body.blocks[block].instructions[..end]
                .iter()
                .enumerate()
                .rev()
            {
                check_cancel(self.cancel)?;
                self.budget.spend(1, 0)?;
                if dominates
                    && (at.0 != block || i < at.1)
                    && let Some(prev) = self.field(op)
                    && prev.root == field.root
                    && prev.layout == field.layout
                    && prev.values.width() == field.values.width()
                {
                    if source.is_some_and(|s| s != prev.values) {
                        return Ok(None);
                    }
                    source = Some(prev.values);
                    continue 'walk;
                }
                if self.kills(op, field, &mut bound)? {
                    return Ok(None);
                }
            }
            for &pred in &self.dom.predecessors[block] {
                self.budget.spend(1, 64)?;
                if pred == BlockParams::ENTRY {
                    return Ok(None);
                }
                if seen.insert(pred) {
                    let pred = pred as usize;
                    pending.push((pred, self.body.blocks[pred].instructions.len()));
                }
            }
        }
        if source.is_some() {
            edits.bound.append(&mut bound);
        }
        Ok(source)
    }

    fn run(mut self) -> Result<Changes, Error> {
        self.identify()?;
        let mut edits = Changes::default();
        for &block in &self.dom.order {
            for (i, op) in self.body.blocks[block].instructions.iter().enumerate() {
                check_cancel(self.cancel)?;
                if let Some(field) = self.field(op)
                    && !field.store
                    && let Some(values) = self.reaching((block, i), field, &mut edits)?
                {
                    self.budget.spend(1, 96)?;
                    edits.copies.insert((block, i), values);
                    edits.growth += values.width() - 1;
                }
            }
        }
        if self.body.has_loop() {
            self.hoist(&mut edits)?;
        }
        Ok(edits)
    }
}

impl Changes {
    fn apply(self, body: &mut JitBody) {
        // Replace reads without renaming their consumers or recovery homes.
        for ((block, pos), values) in self.copies.into_iter().rev() {
            let ops = &mut body.blocks[block].instructions;
            let Op::Field { transfer, .. } = ops[pos] else {
                unreachable!()
            };
            let dest = match transfer {
                Transfer::ReadScalar(dst) => ScalarGroup::One([dst]),
                Transfer::ReadGroup(words) => words,
                _ => unreachable!(),
            };
            ops.splice(
                pos..=pos,
                dest.as_slice()
                    .iter()
                    .zip(values.as_slice())
                    .map(|(&dst, &src)| Op::Copy { dst, src }),
            );
        }
        // Find moves by SSA definition, independent of any expanded copies.
        for movement in self.moves {
            movement.apply(body);
        }
    }
}

impl Graph<'_> {
    pub(super) fn memory(
        &mut self,
        binding: Binding,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let mut budget = Budget::new(self.config);
        let effects = match Effects::derive(&self.bodies, binding, &mut budget, cancel) {
            Ok(effects) => effects,
            Err(e) if e.is_unsupported() => {
                Effects::derive(&[], Binding::Rebindable, &mut budget, cancel)?
            }
            Err(e) => return Err(e),
        };
        for index in 0..self.bodies.len() {
            check_cancel(cancel)?;
            let Some(body) = &self.bodies[index] else {
                continue;
            };
            if body.refs.is_empty()
                || !body
                    .blocks
                    .iter()
                    .flat_map(|b| &b.instructions)
                    .any(|op| matches!(op, Op::Field { .. }))
            {
                continue;
            }
            let search = Search {
                body,
                dom: &self.facts[index].as_ref().expect("present SSA").dominance,
                effects: &effects,
                aliases: vec![],
                fresh: BTreeSet::new(),
                budget: &mut self.budgets[index],
                cancel,
            };
            let mut changes = match search.run() {
                Ok(edits) => edits,
                Err(e) if e.is_unsupported() => continue,
                Err(e) => return Err(e),
            };
            if changes.moves.is_empty() && changes.copies.is_empty() {
                continue;
            }
            let sources = match effects::sources(
                &self.bodies,
                mem::take(&mut changes.bound),
                &mut budget,
                cancel,
            ) {
                Ok(sources) => sources,
                Err(e) if e.is_unsupported() => continue,
                Err(e) => return Err(e),
            };
            let (steps, bytes) = footprint(body);
            let cost = EditCost {
                steps,
                bytes: bytes + changes.growth * 512,
                growth: changes.growth,
                ..EditCost::default()
            };
            if self.edit(index, cost, cancel, |body, _| changes.apply(body))? && !sources.is_empty()
            {
                self.memory_assumptions.insert(index, sources);
            }
        }
        Ok(())
    }
}
