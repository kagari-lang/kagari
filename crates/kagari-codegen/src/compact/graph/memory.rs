//! Reuse dominating field values on the checked SSA graph. References also
//! require an uninterrupted physical home on every path to the second read.
mod effects;
mod loops;
#[cfg(test)]
mod tests;

use self::effects::{Effects, Words};
use super::{
    Binding, Budget, Dominance, EditCost, Graph, check_cancel, footprint,
    values::{Bank, Values},
};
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
    mem, slice,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Scalars(ScalarGroup<u32>),
    Root(u32),
}

impl Value {
    fn as_slice(&self) -> &[u32] {
        match self {
            Self::Scalars(ids) => ids.as_slice(),
            Self::Root(id) => slice::from_ref(id),
        }
    }
}

#[derive(Clone, Copy)]
struct Field {
    root: u32,
    layout: FieldLayout,
    words: Words,
    values: Value,
    store: bool,
}

#[derive(Default)]
struct Changes {
    copies: BTreeMap<(usize, usize), Value>,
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

    // Loop motion remains scalar-only, even for an immutable reference.
    fn field(&self, op: &Op) -> Option<Field> {
        self.access(op)
            .filter(|field| matches!(field.values, Value::Scalars(_)))
    }

    fn access(&self, op: &Op) -> Option<Field> {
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
            Transfer::ReadScalar(dst) => (Value::Scalars(ScalarGroup::One([dst])), false),
            Transfer::ReadGroup(group) => (Value::Scalars(group), false),
            Transfer::WriteScalar(src) => (Value::Scalars(ScalarGroup::One([src])), true),
            Transfer::WriteGroup(group) => (Value::Scalars(group), true),
            // A hidden input belongs to the selected inline scope, not just
            // the physical offset of its receiver or capture prefix.
            Transfer::ReadRoot(dst) if layout.shape != FieldShape::Prefix => {
                (Value::Root(dst), false)
            }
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
    ) -> Result<Option<Value>, Error> {
        let reference = matches!(field.values, Value::Root(_));
        let mut overwritten = Vec::new();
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
                    && let Some(prev) = self.access(op)
                    && prev.root == field.root
                    && prev.layout == field.layout
                    && matches!(prev.values, Value::Root(_)) == reference
                    && prev.values.as_slice().len() == field.values.as_slice().len()
                {
                    if source.is_some_and(|s| s != prev.values) {
                        return Ok(None);
                    }
                    source = Some(prev.values);
                    continue 'walk;
                }
                if reference {
                    if effects::root_barrier(op) {
                        return Ok(None);
                    }
                    let writes = Values::instruction(op, self.body, self.budget)?.writes;
                    for (id, bank) in writes {
                        if bank == Bank::Root {
                            self.budget.spend(1, 16)?;
                            overwritten.push(self.body.ssa.homes[id as usize]);
                        }
                    }
                }
                if self.kills(op, field, &mut bound)? {
                    return Ok(None);
                }
            }
            if reference
                && let Some(join) = self.body.blocks[block].parameters.get(&self.body.ssa.joins)
            {
                self.budget
                    .spend(join.columns().len(), join.columns().len() * 16)?;
                overwritten.extend(join.parameters().map(|id| self.body.ssa.homes[id as usize]));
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
        // CopyRoot reads the current home, not a saved SSA machine value.
        // Check only the interval: the destination itself may reuse that home.
        if let (Some(Value::Root(src)), Value::Root(dst)) = (source, field.values)
            && (self.body.root_type(src) != self.body.root_type(dst)
                || overwritten.contains(&self.body.ssa.homes[src as usize]))
        {
            return Ok(None);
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
                if let Some(field) = self.access(op)
                    && !field.store
                    && let Some(values) = self.reaching((block, i), field, &mut edits)?
                {
                    self.budget.spend(1, 96)?;
                    edits.copies.insert((block, i), values);
                    edits.growth += values.as_slice().len() - 1;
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
            if let (Transfer::ReadRoot(dst), Value::Root(src)) = (transfer, values) {
                ops[pos] = Op::CopyRoot { dst, src };
                continue;
            }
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
            self.edit_with_sources(index, cost, sources, cancel, |body, _| changes.apply(body))?;
        }
        Ok(())
    }
}
