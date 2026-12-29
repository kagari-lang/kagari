//! A worker request visits only the bounded set of direct inputs. The
//! caller's linked instructions continue to own the ordinary fallback.
use super::{
    BODY_LIMIT, Body, JitCache, JitPreparationError, JitSnapshot, LOOP, RECOVERY_WORK, SKIP,
    WORK_LIMIT, charge,
};
use crate::code::{BodyIndex, ProgramImage, patch::Dependency};
use kagari_base::cancellation::CancellationToken;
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
    map_edges(body, local, |i, _| resolve(i));
}

/// Stored interface proofs name stable ordinary slots. The verified
/// receiver and method ordinal still own the dynamic fallback.
pub(super) fn map_edges(
    body: &mut JitBody,
    local: usize,
    mut resolve: impl FnMut(usize, bool) -> Option<u32>,
) {
    for block in &mut body.blocks {
        if let ScalarTerminator::Select(table) = &mut block.terminator {
            table.site.0 = local;
        }
        for op in &mut block.instructions {
            // After a factory expands, the optimizer can recover a call
            // target from either form of constructor. The allocation's
            // opaque Runtime request still names its defining wire.
            let mut edge = |i| resolve(i, false).unwrap_or(u32::MAX);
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
                            let i = resolve(target.index(), true)?;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Cold,
    Alone,
    Recovery,
    Exact,
}

pub(super) struct Selection {
    pub(super) bodies: Vec<Option<JitBody>>,
    pub(super) selected: Vec<Weak<Body>>,
    pub(super) origins: Box<[u32]>,
    pub(super) slots: usize,
    pub(super) kind: Kind,
    pub(super) omitted: Vec<Dependency>,
}

/// Only lexical edges keep the original projected address. Ordinary calls
/// consume the frozen route, even if the old address now holds a sibling.
fn project(
    snapshot: &JitSnapshot,
    source: &Body,
    input: &JitBody,
    image: u64,
    program: Option<&ProgramImage>,
) -> JitBody {
    let mut result = input.clone();
    let Some(program) = program else {
        return result;
    };
    map_edges(&mut result, source.id.local as usize, |wire, interface| {
        if interface {
            return Some(program.inline_target(FunctionRef::new(wire))?.index());
        }
        let address = u32::try_from(wire).ok()?;
        let old = snapshot.body(address)?.id;
        let new = program.native_target(BodyIndex::new(address))?.body.id();
        (old.image == source.id.image && new == old).then_some(address)
    });
    if source.id.image != image {
        // An indirect miss uses the root's closure directory. Signature
        // numbers are local to a verification product, unlike live tags.
        for op in result.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
            if let JitInstruction::Dispatch(group) = op {
                group.signature = None;
            }
        }
    }
    rebind(&mut result, program);
    result
}

fn rebind(result: &mut JitBody, program: &ProgramImage) {
    for op in result
        .blocks
        .iter_mut()
        .flat_map(|block| &mut block.instructions)
    {
        if let JitInstruction::Direct(call) = op
            && let Some(slot) = call.slot
        {
            // Relocation already proved a surviving original edge. Its
            // verified physical window is independent of earlier revisions.
            if call.target != u32::MAX as usize
                && program
                    .direct_target(slot)
                    .is_some_and(|(index, _)| index.index() as usize == call.target)
            {
                continue;
            }
            call.target = program
                .inline_target(slot)
                .map_or(u32::MAX, |index| index.index()) as usize;
        }
    }
}

fn lexical_inputs(body: &JitBody) -> impl Iterator<Item = u32> + '_ {
    let instructions = || body.blocks.iter().flat_map(|block| &block.instructions);
    let dispatch = instructions()
        .filter_map(|op| match op {
            JitInstruction::Dispatch(group) => {
                Some(group.arms.iter().map(|site| site.target as u32))
            }
            _ => None,
        })
        .flatten();
    body.blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match op {
            JitInstruction::Construct(Constructor {
                kind: ConstructorKind::Closure(target),
                ..
            }) => Some(target.index() as u32),
            JitInstruction::Allocate(plan) => match plan.site.kind {
                ConstructorKind::Closure(target) => Some(target.index() as u32),
                _ => None,
            },
            _ => None,
        })
        .chain(dispatch)
}

fn direct_inputs(body: &JitBody) -> impl Iterator<Item = u32> + '_ {
    body.blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|op| match op {
            JitInstruction::Direct(call) if call.target != u32::MAX as usize => {
                Some(call.target as u32)
            }
            JitInstruction::Call(site) => match site.target {
                CallTarget::Current(target) | CallTarget::Helper(target) if target != u32::MAX => {
                    Some(target)
                }
                CallTarget::Interface {
                    implementation: Some(target),
                    ..
                } => Some(target.index() as u32),
                _ => None,
            },
            _ => None,
        })
}

fn densify(bodies: &mut Vec<Option<JitBody>>, locals: &HashMap<u32, u32>) {
    let missing = bodies
        .iter()
        .position(Option::is_none)
        .unwrap_or(bodies.len());
    let mut used = false;
    for (local, input) in bodies.iter_mut().enumerate() {
        if let Some(input) = input {
            relocate(input, local, |i| {
                // The last ABI address is a legal root but also the
                // projected hole marker. Never resolve a hole through it.
                Some(
                    u32::try_from(i)
                        .ok()
                        .filter(|&i| i != u32::MAX)
                        .and_then(|i| locals.get(&i).copied())
                        .unwrap_or_else(|| {
                            used = true;
                            missing as u32
                        }),
                )
            });
        }
    }
    if used && missing == bodies.len() {
        bodies.push(None);
    }
}

impl JitCache {
    /// A patch reference has a checked signature but no local body. Complete
    /// its call plan after resolving the installed projection, before wire
    /// relocation can discard the reference.
    pub(crate) fn link_references(
        &self,
        bodies: &mut [Option<JitBody>],
        slots: &[Option<FunctionRef>],
        program: &ProgramImage,
        cancel: &CancellationToken,
    ) -> Result<(), JitPreparationError> {
        let supplied = bodies.len();
        if slots.len() == supplied {
            return Ok(());
        }
        let snapshot = self.state.read();
        for body in bodies.iter_mut().flatten() {
            let locals = [body.refs.len(), body.slots.len()];
            for op in body
                .blocks
                .iter_mut()
                .flat_map(|block| &mut block.instructions)
            {
                cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
                let JitInstruction::Call(site) = op else {
                    continue;
                };
                let CallTarget::Current(wire) = site.target else {
                    continue;
                };
                if (wire as usize) < supplied || site.self_tail {
                    continue;
                }
                let Some(&Some(slot)) = slots.get(wire as usize) else {
                    continue;
                };
                let Some(address) = program.inline_target(slot) else {
                    continue;
                };
                let Some(source) = snapshot.body(address.index()) else {
                    continue;
                };
                if program
                    .ordinary(slot)
                    .is_none_or(|target| target.id() != source.id)
                {
                    continue;
                }
                let callee = &source.input;
                let group = callee
                    .group_result
                    .map(|result| (result.words.width(), result.root));
                if let Some(mut direct) = site.direct(
                    locals,
                    wire,
                    None,
                    callee.scalar_receiver,
                    [callee.ref_count as u32, callee.param_count as u32],
                    group,
                ) {
                    direct.slot = Some(slot);
                    *op = JitInstruction::Direct(Box::new(direct));
                }
            }
        }
        Ok(())
    }

    /// Keep patch wires as the public prefix. An unchanged input can be
    /// imported for a private call independently of its machine-code state.
    pub(crate) fn expand(
        &self,
        bodies: &mut Vec<Option<JitBody>>,
        program: &ProgramImage,
        cancel: &CancellationToken,
    ) -> Result<(), JitPreparationError> {
        let snapshot = self.state.read();
        let origins: Vec<_> = bodies
            .iter()
            .map(|body| body.as_ref().and_then(|b| b.ssa.origin))
            .collect();
        let mut locals = HashMap::new();
        let mut pending = VecDeque::new();
        for (i, body) in bodies.iter_mut().enumerate() {
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            let Some(body) = body else { continue };
            locals.insert(origins[i].expect("linked native origin"), i as u32);
            relocate(body, i, |wire| origins.get(wire).copied().flatten());
            rebind(body, program);
            pending.extend(direct_inputs(body).chain(lexical_inputs(body)));
        }
        let mut budget = RECOVERY_WORK;
        let mut visited = HashSet::new();
        while let Some(address) = pending.pop_front() {
            cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
            if address == u32::MAX || locals.contains_key(&address) || !visited.insert(address) {
                continue;
            }
            let Some(source) = snapshot.body(address) else {
                continue;
            };
            let Some(target) = program.native_target(BodyIndex::new(address)) else {
                continue;
            };
            if target.body.id() != source.id {
                continue;
            }
            let input = &source.input;
            let Some(left) = charge(input, budget) else {
                continue;
            };
            budget = left;
            let Ok(local) = u32::try_from(bodies.len()) else {
                break;
            };
            if local == u32::MAX {
                break;
            }
            let projected = project(&snapshot, source, input, program.image_id(), Some(program));
            pending.extend(direct_inputs(&projected).chain(lexical_inputs(&projected)));
            locals.insert(address, local);
            bodies.push(Some(projected));
        }
        densify(bodies, &locals);
        Ok(())
    }
}

impl Selection {
    pub(super) fn new(
        snapshot: &JitSnapshot,
        root: &Arc<Body>,
        program: Option<&ProgramImage>,
    ) -> Result<Option<Self>, &'static str> {
        if !snapshot.matches(root)
            || snapshot
                .index
                .get(root.id)
                .is_some_and(|row| row.satisfies(false))
        {
            return Ok(None);
        }
        let kind = root.sample.selection_kind();
        let recover = snapshot.general(root).is_some() || kind == Kind::Recovery;
        let mut isolated = kind == Kind::Alone;
        let mut pending = VecDeque::from([(root.address, true)]);
        let mut visited = HashSet::new();
        let mut public = Vec::new();
        let mut private = Vec::new();
        let mut budget = RECOVERY_WORK;
        let mut publish = WORK_LIMIT;
        let mut omitted = Vec::new();
        while let Some((i, demand)) = pending.pop_front() {
            if (i == u32::MAX && i != root.address) || !visited.insert(i) {
                continue;
            }
            let Some(body) = snapshot.body(i) else {
                if demand
                    && let Some(target) = program.and_then(|p| p.native_target(BodyIndex::new(i)))
                {
                    omitted.push(Dependency::Definition(target.body.id()));
                }
                continue;
            };
            // A predicted loop from a lexical value may run as a saved
            // closure under another generation. It has its own admission.
            if recover && !demand && body.hot.is_some() {
                continue;
            }
            // Discover the graph from the current checked inputs. Neither
            // a previous artifact nor a recycled address is evidence here.
            let Some(left) = charge(&body.input, budget) else {
                if demand {
                    omitted.push(Dependency::Definition(body.id));
                }
                continue;
            };
            budget = left;
            let projected = project(snapshot, body, &body.input, root.id.image, program);
            if isolated {
                // A leaf already has its entire context, even after a split.
                isolated = direct_inputs(&projected)
                    .chain(lexical_inputs(&projected))
                    .any(|target| target != i && target != u32::MAX);
            } else {
                pending.extend(direct_inputs(&projected).map(|i| (i, demand)));
                // Constructing a closure does not sample its body.
                pending.extend(lexical_inputs(&projected).map(|i| (i, false)));
            }
            // Publishing a sibling has a separate, smaller budget. A
            // private copy stays available irrespective of that decision.
            if demand
                && public.len() < BODY_LIMIT
                && body.id.image == root.id.image
                && (i == root.address || snapshot.current(i).is_none())
                && (i == root.address
                    || match body.sample.selection_kind() {
                        Kind::Alone => false,
                        Kind::Recovery => true,
                        _ => !recover || snapshot.general(body).is_some(),
                    })
                && let Some(left) = charge(&body.input, publish)
            {
                publish = left;
                public.push((body, projected));
            } else if i == root.address {
                root.sample.count.store(SKIP, Ordering::Relaxed);
                return Err("tiered root exceeds the work budget");
            } else {
                private.push((body, projected));
            }
        }
        if public.is_empty() {
            root.sample.count.store(SKIP, Ordering::Relaxed);
            return Err("tiered root exceeds the work budget");
        }
        // Only this root exhausted its context. Keep all available
        // private inputs, but let siblings request their own full budget.
        if !omitted.is_empty() {
            private.extend(public.drain(1..));
        }
        let mut selected = Vec::with_capacity(public.len());
        let prefix = public.len();
        let mut origins = Vec::new();
        let mut bodies = Vec::new();
        let mut locals = HashMap::new();
        for (body, projected) in public.into_iter().chain(private) {
            if bodies.len() < prefix {
                selected.push(Arc::downgrade(body));
                body.sample.count.store(SKIP, Ordering::Relaxed);
            }
            locals.insert(body.address, bodies.len() as u32);
            origins.push(body.address);
            bodies.push(Some(projected));
        }
        densify(&mut bodies, &locals);
        origins.resize(bodies.len(), u32::MAX);
        Ok(Some(Self {
            bodies,
            selected,
            origins: origins.into_boxed_slice(),
            slots: snapshot.slots,
            omitted,
            kind: if isolated {
                Kind::Alone
            } else if recover {
                Kind::Recovery
            } else {
                Kind::Cold
            },
        }))
    }

    pub(super) fn grouped(&self) -> bool {
        self.bodies.iter().skip(1).any(Option::is_some)
    }

    pub(super) fn retry(&self) {
        for body in self.selected.iter().filter_map(Weak::upgrade) {
            body.sample.count.store(LOOP, Ordering::Relaxed);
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
    fn a_missing_edge_cannot_bind_the_last_abi_address() {
        let cancel = CancellationToken::default();
        let program = verify(calling_product(i32_constant(7), false));
        let mut bodies = project_image(&program, &cancel).unwrap();
        let caller = bodies[0].as_mut().unwrap();
        let JitInstruction::Direct(call) = &mut caller.blocks[0].instructions[0] else {
            unreachable!()
        };
        call.target = u32::MAX as usize;
        densify(&mut bodies, &HashMap::from([(u32::MAX, 1)]));
        let JitInstruction::Direct(call) = &bodies[0].as_ref().unwrap().blocks[0].instructions[0]
        else {
            unreachable!()
        };
        assert!(bodies[call.target].is_none());
        assert!(bodies[1].is_some());
    }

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
        let changes = Changes::prepare(
            4,
            Default::default(),
            bodies,
            (0, &[], &[None; 4]),
            None,
            &cancel,
        )
        .unwrap();
        let (snapshot, _) = changes.apply(JitSnapshot::default(), &cancel).unwrap();
        let batch = Selection::new(&snapshot, snapshot.body(2).unwrap(), None)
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
