//! Move an identity to the first escape that dominates every observation.
//! A virtual prefix may contain field projections and pure calculations, but
//! no other publication, fault or write. The slow path still enters the
//! original allocation or factory with its evaluated SSA arguments.
use super::{
    Analysis, Bank, Budget, Edits, Error, Home, JitBody, Object, Op, Point, Source, Transfer,
    Values, check_cancel,
};
use crate::compact::graph::inline::prefix::total;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitSlot, JumpKind, ScalarTerminator as Term};
use std::collections::BTreeSet;

pub(super) struct Motion {
    pub(super) at: usize,
    make: Op,
    source: Point,
    bypass: Option<usize>,
    erase: Vec<Point>,
}

impl Object {
    fn producer(&self, body: &JitBody, original: &JitBody, at: usize) -> Option<(Motion, u32)> {
        let working = &body.ssa.working;
        let mut plan = Motion {
            at,
            make: body.blocks[self.at.0].instructions[self.at.1].clone(),
            source: self.at,
            bypass: None,
            erase: vec![],
        };
        let Source::Constructor(site) = self.site else {
            return None;
        };
        let Some(scope) = working.scope(site.pc as usize) else {
            return Some((plan, site.dst));
        };
        // A call that has been cloned is still the sole recovery owner
        // of any physical allocation in that callee.
        let fragment = working.fragments.iter().find(|f| f.residual == at)?;
        let site = original
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .find_map(|op| match op {
                Op::Direct(call) if call.pc == scope.call => Some(call),
                _ => None,
            })?;
        let JitSlot::Root(dst) = site.result else {
            return None;
        };
        if !self.aliases.contains(&dst) {
            return None;
        }
        plan.source = body.blocks.iter().enumerate().find_map(|(b, block)| {
            block
                .instructions
                .iter()
                .position(|op| matches!(op,Op::Poll{pc} if *pc==site.pc))
                .map(|i| (b, i))
        })?;
        plan.bypass = Some(fragment.success);
        plan.make = Op::Direct(site.clone());
        Some((plan, dst))
    }

    /// The materializer and all terminal observations must see the same
    /// values in their original recovery homes. Decline object merges,
    /// separate escape arms, intervening aliases and loop-carried motion.
    pub(super) fn placement(
        &self,
        body: &JitBody,
        original: &JitBody,
        facts: &Analysis,
        nodes: &[Vec<Values>],
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<Option<Motion>, Error> {
        let Source::Constructor(site) = self.site else {
            return Ok(None);
        };
        if !self.stores.is_empty() || !self.writes.is_empty() {
            return Ok(None);
        }
        let dom = &facts.dominance;
        let Some(&at) = dom.order.iter().find(|&&b| {
            self.escapes
                .range((b, 0)..=(b, usize::MAX))
                .next()
                .is_some()
        }) else {
            return Ok(None);
        };
        if at == self.at.0
            || !dom.dominates(self.at.0, at)
            || self.escapes.iter().any(|&(b, _)| !dom.dominates(at, b))
        {
            return Ok(None);
        }
        let Some((mut motion, dst)) = self.producer(body, original, at) else {
            return Ok(None);
        };
        if self.view.is_some() && motion.bypass.is_none() {
            return Ok(None);
        }
        let region = body.ssa.working.fragments.iter().find(|f| f.residual == at);
        if site.requires_host_check {
            let Op::FrameFits { pc, .. } = body.blocks[self.at.0].instructions[self.at.1 + 1]
            else {
                unreachable!()
            };
            if !self.fields.is_empty()
                || motion.bypass.is_some()
                || region.is_none_or(|f| f.call != pc)
            {
                return Ok(None);
            }
        }
        let mut erased = self.aliases.clone();
        erased.remove(&dst);
        let cleared = |id: u32| {
            let home = body.ssa.homes[id as usize];
            if !matches!(home, Home::Root(_)) {
                return true;
            }
            // A deferred call keeps all its original inputs intact
            // until it either materializes or polls on the bypass.
            if motion.bypass.is_some() {
                return id == dst;
            }
            !site
                .args
                .deferred_roots(&body.ssa.operands)
                .iter()
                .any(|&arg| body.ssa.homes[arg as usize] == home)
        };
        if !cleared(site.dst) {
            return Ok(None);
        }
        for &(b, i) in &self.copies {
            let Op::CopyRoot { dst, .. } = body.blocks[b].instructions[i] else {
                unreachable!()
            };
            if dom.dominates(at, b) {
                erased.remove(&dst);
            } else if cleared(dst) {
                motion.erase.push((b, i));
            } else {
                return Ok(None);
            }
        }
        for &b in &dom.order {
            if !dom.dominates(at, b) {
                continue;
            }
            for node in &nodes[b] {
                budget.spend(1 + node.reads.len(), 0)?;
                if node
                    .reads
                    .iter()
                    .any(|&(id, bank)| bank != Bank::Scalar && erased.contains(&id))
                {
                    return Ok(None);
                }
            }
        }
        // If the destination can be reached again without another
        // execution of the producer, moving it would duplicate identity.
        let mut back = dom.predecessors[at].clone();
        let mut seen = BTreeSet::new();
        while let Some(pred) = back.pop() {
            let b = pred as usize;
            if b == self.at.0 || !seen.insert(b) {
                continue;
            }
            if b == at || b >= body.blocks.len() || body.blocks[b].terminator.is_latch() {
                return Ok(None);
            }
            budget.spend(dom.predecessors[b].len() + 1, 64)?;
            back.extend(&dom.predecessors[b]);
        }
        // All paths from a factory must reach either its original
        // physical call or the matching poll on the non-escaping exit.
        let mut work = vec![motion.source.0];
        let mut visited = BTreeSet::new();
        let mut bypassed = false;
        while let Some(b) = work.pop() {
            check_cancel(cancel)?;
            if b == at || !visited.insert(b) {
                continue;
            }
            if motion.bypass == Some(b) {
                bypassed = true;
                continue;
            }
            let block = &body.blocks[b];
            let first = if b == motion.source.0 {
                motion.source.1 + 1
            } else {
                0
            };
            budget.spend(block.instructions.len() + 1, 64)?;
            if b != motion.source.0
                && block.parameters.get(&body.ssa.joins).is_some_and(|j| {
                    j.columns()
                        .any(|(dst, _)| matches!(body.ssa.homes[dst as usize], Home::Root(_)))
                })
            {
                return Ok(None);
            }
            for (i, op) in block.instructions.iter().enumerate().skip(first) {
                if (b, i) == self.at {
                    continue;
                }
                if !total(op)
                    && !matches!(op,Op::FrameFits{pc,..} if region.is_some_and(|f|f.call==*pc))
                {
                    return Ok(None);
                }
                if nodes[b][i].writes.iter().any(|&(id, _)| {
                    matches!(body.ssa.homes[id as usize], Home::Root(_))
                        && !self.aliases.contains(&id)
                }) {
                    return Ok(None);
                }
            }
            match block.terminator {
                Term::Jump {
                    kind: JumpKind::Forward | JumpKind::Fallthrough,
                    ..
                }
                | Term::Branch { .. }
                | Term::Switch { .. } => {}
                Term::Return { .. } if motion.bypass.is_none() => {
                    bypassed = true;
                    continue;
                }
                _ => return Ok(None),
            }
            for to in block.terminator.successors() {
                if motion.bypass.is_none() && !seen.contains(&to) && to != at {
                    // The object dies on this arm. Reads before that
                    // point are scalarized independently of its effects.
                    bypassed = true;
                } else {
                    work.push(to);
                }
            }
        }
        if !bypassed {
            return Ok(None);
        }
        Ok(Some(motion))
    }
}

impl Motion {
    pub(super) fn apply(
        self,
        body: &mut JitBody,
        object: &Object,
        facts: &Analysis,
        edits: &mut Edits,
    ) -> Result<(), Error> {
        if let Source::Constructor(site) = object.site
            && site.requires_host_check
        {
            let Op::FrameFits { check_captures, .. } =
                &mut body.blocks[object.at.0].instructions[object.at.1 + 1]
            else {
                unreachable!()
            };
            *check_captures = true;
        }
        if let Some(((b, i), n)) = object.view
            && !facts.dominance.dominates(self.at, b)
        {
            let Op::Probe { view, .. } = &mut body.blocks[b].instructions[i] else {
                unreachable!()
            };
            let Source::Constructor(site) = object.site else {
                unreachable!()
            };
            if view.replace((n, site)).is_some() {
                return Err(Error::unsupported(
                    "multiple private inputs to one decision",
                ));
            }
        }
        if self.bypass.is_some() {
            edits.replace.insert(self.source, vec![]);
        }
        // The original root liveness map can include a now-virtual
        // identity. Give every such physical home a valid null value
        // even on the path where no allocation or physical call runs.
        let clear = |edits: &mut Edits, id: u32| {
            let home = edits.homes[id as usize];
            matches!(home, Home::Root(_)).then(|| Op::ClearRoot {
                dst: edits.define(home),
            })
        };
        for (b, i) in self.erase {
            let Op::CopyRoot { dst, .. } = body.blocks[b].instructions[i] else {
                unreachable!()
            };
            let mut replacement = vec![];
            if self.bypass.is_none() {
                replacement.extend(clear(edits, dst));
            }
            edits.replace.insert((b, i), replacement);
        }
        // A fully deferred closure uses the original evaluated arguments
        // on the residual arm. No local capture copies are needed.
        let (initial, mut create) = if object.fields.is_empty() {
            (vec![], vec![])
        } else {
            object.initial(body, edits)?
        };
        create.extend(clear(edits, object.site.dst()));
        edits.replace.insert(object.at, create);
        for (&b, fields) in &object.fields {
            if facts.dominance.dominates(self.at, b) {
                continue;
            }
            for &(i, field, transfer) in fields {
                let copies = match transfer {
                    Transfer::ReadScalar(dst) => vec![Op::Copy {
                        dst,
                        src: initial[field],
                    }],
                    Transfer::ReadRoot(dst) => vec![Op::CopyRoot {
                        dst,
                        src: initial[field],
                    }],
                    Transfer::ReadGroup(words) => words
                        .as_slice()
                        .iter()
                        .enumerate()
                        .map(|(n, &dst)| Op::Copy {
                            dst,
                            src: initial[field + n],
                        })
                        .collect(),
                    _ => unreachable!(),
                };
                edits.replace.insert((b, i), copies);
            }
        }
        if let Some(success) = self.bypass {
            let Op::Direct(ref call) = self.make else {
                unreachable!()
            };
            edits.insert.push((success, Op::Poll { pc: call.pc }));
            let JitSlot::Root(dst) = call.result else {
                unreachable!()
            };
            if let Some(null) = clear(edits, dst) {
                edits.insert.push((success, null));
            }
        }
        edits.insert.push((self.at, self.make));
        Ok(())
    }
}
