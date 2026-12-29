//! Recompile one exact loop against the adopted ordinary slots.
//! Keep its general entry usable while that work runs.
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
};

use crate::code::ProgramImage;
use kagari_exec::jit::{CallTarget, ConstructorKind, JitBody, JitInstruction, ScalarTerminator};

use super::{
    BODY_LIMIT, Body, JitSnapshot, LOOP, SKIP, Sampling, WORK_LIMIT, charge,
    selection::{Kind, Selection, relocate},
};

fn independent(body: &JitBody) -> bool {
    charge(body, WORK_LIMIT).is_some()
        && body.blocks.iter().flat_map(|b| &b.instructions).all(|op| {
            !matches!(
                op,
                JitInstruction::Direct(_) | JitInstruction::Dispatch(_) | JitInstruction::Call(_)
            )
        })
}

fn ordinary_targets(body: &JitBody) -> Option<()> {
    if !body.has_loop() {
        return None;
    }
    charge(body, WORK_LIMIT)?;
    let mut slots = HashSet::new();
    for block in &body.blocks {
        if matches!(block.terminator, ScalarTerminator::NativeFailure { .. }) {
            return None;
        }
        for op in &block.instructions {
            match op {
                JitInstruction::Direct(site) => {
                    slots.insert(site.slot?.index() as u32);
                    if slots.len() == BODY_LIMIT {
                        return None;
                    }
                }
                JitInstruction::Call(site) if matches!(site.target, CallTarget::Current(_)) => {
                    return None;
                }
                JitInstruction::Construct(site)
                    if matches!(site.kind, ConstructorKind::Closure(_)) =>
                {
                    return None;
                }
                JitInstruction::Dispatch(_) | JitInstruction::Allocate(_) => return None,
                _ => {}
            }
        }
    }
    (!slots.is_empty()).then_some(())
}

pub(super) fn loop_counter(body: &JitBody) -> Option<Box<Sampling>> {
    ordinary_targets(body).map(|_| Box::new(Sampling::new(LOOP)))
}

impl Selection {
    /// A first request from an escaped definition can arrive after its
    /// address was reused. Compile only the general entry, with no
    /// assumptions about the current occupants of any address.
    pub(super) fn detached(snapshot: &JitSnapshot, root: &Arc<Body>) -> Option<Self> {
        root.sample.count.store(SKIP, Ordering::Relaxed);
        let body = &root.input;
        charge(body, WORK_LIMIT)?;
        let mut caller = body.clone();
        caller.export_leaf = None;
        relocate(&mut caller, 0, |_| Some(1));
        Some(Self {
            selected: vec![Arc::downgrade(root)],
            origins: Box::new([root.address, u32::MAX]),
            bodies: vec![Some(caller), None],
            slots: snapshot.slots,
            kind: Kind::Exact,
            omitted: Vec::new(),
        })
    }

    pub(super) fn retained(
        snapshot: &JitSnapshot,
        root: &Arc<Body>,
        program: Option<&ProgramImage>,
    ) -> Option<Self> {
        let hot = root.hot.as_ref()?;
        hot.count.store(SKIP, Ordering::Relaxed);
        let (mut caller, mut remaining) = {
            let body = &root.input;
            let remaining = charge(body, WORK_LIMIT)?;
            (body.clone(), remaining)
        };

        let selected = vec![Arc::downgrade(root)];
        let mut origins = vec![root.address];
        let mut bodies = vec![None];
        let mut targets = HashMap::new();
        caller.export_leaf = None;
        relocate(&mut caller, 0, |_| None);
        for block in &mut caller.blocks {
            for op in &mut block.instructions {
                if let JitInstruction::Direct(site) = op {
                    let address = program?.inline_target(site.slot?)?.index();
                    let body = snapshot.body(address)?;
                    if let Some(index) = targets.get(&address) {
                        site.target = *index;
                        continue;
                    }
                    if Arc::ptr_eq(body, root) {
                        return None;
                    }
                    let callee = &body.input;
                    if !independent(callee) {
                        return None;
                    }
                    remaining = charge(callee, remaining)?;
                    let mut callee = callee.clone();
                    // The artifact's own leaf proof can justify an omitted
                    // child frame even if no public entry has been installed.
                    site.target = bodies.len();
                    targets.insert(address, site.target);
                    relocate(&mut callee, site.target, |_| None);
                    bodies.push(Some(callee));
                    origins.push(address);
                }
            }
        }
        bodies[0] = Some(caller);
        Some(Self {
            selected,
            origins: origins.into_boxed_slice(),
            bodies,
            slots: snapshot.slots,
            kind: Kind::Exact,
            omitted: Vec::new(),
        })
    }
}
