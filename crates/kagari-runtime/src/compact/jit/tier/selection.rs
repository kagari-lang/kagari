//! A worker request visits only the bounded set of direct inputs. The
//! caller's linked instructions continue to own the ordinary fallback.
use super::{BODY_LIMIT, Body, LOOP, RECOVERY_WORK, Retry, SKIP, Snapshot, WORK_LIMIT, charge};
use kagari_exec::{
    ids::FunctionRef,
    jit::{CallTarget, Constructor, ConstructorKind, JitBody, JitInstruction, ScalarTerminator},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Weak, atomic::Ordering},
};

pub(super) fn relocate(
    body: &mut JitBody,
    local: usize,
    mut resolve: impl FnMut(usize) -> Option<u32>,
) {
    let mut edge = |i| resolve(i).unwrap_or(u32::MAX);
    for block in &mut body.blocks {
        if let ScalarTerminator::Select(table) = &mut block.terminator {
            table.site.0 = local;
        }
        for op in &mut block.instructions {
            // After a factory expands, the optimizer can recover a call
            // target from either form of constructor. The allocation's
            // opaque Runtime request still names its defining wire.
            let mut constructor = |site: &mut Constructor| {
                if let ConstructorKind::Closure(target) = &mut site.kind {
                    *target = FunctionRef::new(edge(target.index()) as usize);
                }
            };
            match op {
                JitInstruction::Construct(site) => constructor(site),
                JitInstruction::Allocate(plan) => constructor(&mut plan.site),
                JitInstruction::Direct(site) => site.target = edge(site.target) as usize,
                JitInstruction::Dispatch(group) => {
                    for site in &mut group.arms {
                        site.target = edge(site.target) as usize;
                    }
                }
                JitInstruction::Call(site) => match &mut site.target {
                    CallTarget::Current(i) | CallTarget::Helper(i) => *i = edge(*i as usize),
                    CallTarget::Interface { implementation, .. } => {
                        *implementation = implementation.and_then(|target| {
                            let i = edge(target.index());
                            (i != u32::MAX).then(|| FunctionRef::new(i as usize))
                        });
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

pub(super) struct Selection {
    pub(super) bodies: Vec<Option<JitBody>>,
    pub(super) selected: Vec<Weak<Body>>,
    pub(super) borrowed: Vec<Weak<Body>>,
    pub(super) origins: Box<[u32]>,
    pub(super) slots: usize,
    pub(super) retained: bool,
}

impl Selection {
    pub(super) fn new(snapshot: &Snapshot, root: &Arc<Body>) -> Result<Option<Self>, &'static str> {
        if !snapshot.matches(root) || snapshot.index.get(root.address).is_some() {
            return Ok(None);
        }
        let recover = root.initial.get().is_some();
        let mut pending = Vec::new();
        let mut imports = VecDeque::new();
        let mut visited = HashSet::new();
        let mut borrowed = Vec::new();
        let mut selected = Vec::new();
        let mut origins = Vec::new();
        let mut bodies = Vec::new();
        let mut locals = HashMap::new();
        let mut budget = WORK_LIMIT;
        pending.push(root.address);
        while let Some(i) = pending.pop() {
            if selected.len() == BODY_LIMIT {
                break;
            }
            if !visited.insert(i) {
                continue;
            }
            if snapshot.index.get(i).is_some() {
                if recover {
                    imports.push_back(i);
                }
                continue;
            }
            let Some(body) = snapshot.body(i) else {
                continue;
            };
            if body.id.image != root.id.image
                || (recover
                    && (body.initial.get().is_none() || (i != root.address && body.exact_loop())))
            {
                continue;
            }
            let mut input = body.input.lock().expect("private projection");
            let Some(projection) = input.as_deref() else {
                continue;
            };
            let isolated = matches!(projection.retry, Retry::Alone | Retry::Waiting(_));
            if i != root.address && isolated {
                continue;
            }
            let projected = &projection.body;
            let Some(left) = charge(projected, budget) else {
                if i == root.address {
                    input.take();
                    body.sample.store(SKIP, Ordering::Relaxed);
                    return Err("tiered root exceeds the work budget");
                }
                continue;
            };
            budget = left;
            if !isolated {
                if let Some(initial) = body.initial.get() {
                    if i == root.address {
                        pending.extend(
                            snapshot
                                .affected
                                .iter()
                                .copied()
                                .filter(|&address| snapshot.index.get(address).is_none()),
                        );
                    }
                    pending.extend(initial.dependencies());
                } else {
                    for op in projected.blocks.iter().flat_map(|b| &b.instructions) {
                        if let JitInstruction::Direct(site) = op
                            && site.target != u32::MAX as usize
                        {
                            pending.push(site.target as u32);
                        }
                    }
                }
            }
            // Even if the last representable address is the root, no
            // unresolved edge may resolve to it. Keep ordinary replay.
            if i != u32::MAX {
                locals.insert(i, selected.len() as u32);
            }
            selected.push(Arc::downgrade(body));
            origins.push(i);
            bodies.push(Some(projected.clone()));
            body.sample.store(SKIP, Ordering::Relaxed);
        }
        if selected.is_empty() {
            return Ok(None);
        }
        // Several invalidated callers can share a much wider set of
        // already-installed inputs. Bound their combined work separately
        // from the number of entries the worker can publish. A truncated
        // private graph can lose more direct calls than it recovers.
        budget += RECOVERY_WORK - WORK_LIMIT;
        while let Some(i) = imports.pop_front() {
            let Some(body) = snapshot.body(i) else {
                continue;
            };
            if i == u32::MAX || body.id.image != root.id.image {
                continue;
            }
            let input = body.input.lock().expect("private input");
            let Some(input) = input.as_ref() else {
                continue;
            };
            let Some(left) = charge(&input.body, budget) else {
                // No partial installation. Active definitions still have
                // their general code. A later edit can request them again.
                return Err("tiered recovery exceeds the work budget");
            };
            budget = left;
            if let Some(initial) = body.initial.get() {
                imports.extend(
                    initial
                        .dependencies()
                        .filter(|&j| visited.insert(j) && snapshot.index.get(j).is_some()),
                );
            }
            locals.insert(i, bodies.len() as u32);
            borrowed.push(Arc::downgrade(body));
            origins.push(i);
            bodies.push(Some(input.body.clone()));
        }
        let missing = bodies.len() as u32;
        let mut used = false;
        for (local, input) in bodies.iter_mut().enumerate() {
            relocate(input.as_mut().unwrap(), local, |i| {
                Some(*locals.get(&(i as u32)).unwrap_or_else(|| {
                    used = true;
                    &missing
                }))
            });
        }
        if used {
            bodies.push(None);
            origins.push(u32::MAX);
        }
        Ok(Some(Self {
            bodies,
            selected,
            borrowed,
            origins: origins.into_boxed_slice(),
            slots: snapshot.slots,
            retained: false,
        }))
    }

    pub(super) fn grouped(&self) -> bool {
        self.selected.len() > 1 || !self.borrowed.is_empty()
    }

    pub(super) fn stale(&self, snapshot: &Snapshot) -> bool {
        self.borrowed.iter().any(|b| {
            b.upgrade()
                .is_none_or(|b| !snapshot.matches(&b) || snapshot.index.get(b.address).is_none())
        }) || self.selected.iter().enumerate().any(|(i, target)| {
            target.upgrade().is_none_or(|body| {
                if self.retained && i == 0 {
                    return !snapshot.admits(&body);
                }
                !snapshot.matches(&body)
                    || snapshot.index.get(body.address).is_some() != self.retained
            })
        })
    }

    pub(super) fn retry(&self) {
        if self.retained {
            if let Some(root) = self.selected[0].upgrade() {
                root.hot
                    .get()
                    .map_or(&root.sample, |hot| &hot.sample)
                    .store(LOOP, Ordering::Relaxed);
            }
            return;
        }
        for body in self.selected.iter().filter_map(Weak::upgrade) {
            body.sample.store(LOOP, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        code::tests::{calling_product, i32_constant, verify},
        compact::jit::tier::Changes,
    };
    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::native::jit::project_image;
    use kagari_exec::jit::{Allocation, AllocationLayout};

    #[test]
    fn dense_selection_keeps_holes_distinct_from_recycled_addresses_and_closure_wires() {
        let cancel = CancellationToken::default();
        let program = verify(calling_product(i32_constant(7), true));
        let mut bodies = project_image(&program, &cancel).unwrap();
        // Wire zero has no projection. Give its address to a different
        // function of exactly the same signature, selected as a sibling.
        let mut sibling = bodies[0].take().unwrap();
        sibling.ssa.origin = Some(0);
        bodies.push(Some(sibling));
        let root = bodies[2].as_mut().unwrap();
        let ops = &mut root.blocks[0].instructions;
        let JitInstruction::Direct(mut call) = ops[0].clone() else {
            panic!("expected a projected direct call");
        };
        assert_eq!(call.target, 0);
        call.target = 3;
        ops.push(JitInstruction::Direct(call));
        // The optimizer reads the target from the constructor. Runtime
        // independently reads the wire encoded in the allocation request.
        let site = Constructor {
            pc: 4,
            dst: 0,
            kind: ConstructorKind::Closure(FunctionRef::new(3)),
            requires_host_check: false,
            args: Default::default(),
        };
        let layout = AllocationLayout {
            request: 0x300,
            header: 9,
            bitmap: None,
        };
        ops.push(JitInstruction::Construct(site));
        ops.push(JitInstruction::Allocate(Box::new(Allocation {
            site,
            layout,
        })));
        let changes = Changes::prepare(4, vec![], bodies, (0, &[]), None, &cancel).unwrap();
        let (snapshot, _) = changes.apply(Snapshot::default(), &cancel).unwrap();
        let batch = Selection::new(&snapshot, snapshot.body(2).unwrap())
            .unwrap()
            .unwrap();
        let mut caller = batch.bodies[0].clone().unwrap();
        let [
            JitInstruction::Direct(missing),
            JitInstruction::Direct(present),
            JitInstruction::Construct(plain),
            JitInstruction::Allocate(linked),
        ] = caller.blocks[0].instructions.as_slice()
        else {
            panic!("unexpected selected inputs");
        };
        assert!(batch.bodies[missing.target].is_none());
        assert_eq!(
            batch.bodies[present.target].as_ref().unwrap().ssa.origin,
            Some(0)
        );
        assert_eq!(
            plain.kind,
            ConstructorKind::Closure(FunctionRef::new(present.target))
        );
        assert_eq!(linked.site, *plain);
        assert_eq!(linked.layout, layout);

        // Rebinding a retained body starts without any selected siblings.
        relocate(&mut caller, 0, |_| None);
        let JitInstruction::Allocate(missing) = &caller.blocks[0].instructions[3] else {
            unreachable!();
        };
        let ConstructorKind::Closure(target) = missing.site.kind else {
            unreachable!();
        };
        assert!(batch.bodies.get(target.index()).is_none());
        assert_eq!(missing.layout, layout);
    }
}
