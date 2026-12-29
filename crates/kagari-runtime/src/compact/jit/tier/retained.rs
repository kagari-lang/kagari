//! Recompile one exact loop against the adopted ordinary slots.
//! Keep its general entry usable while that work runs.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Weak,
        atomic::{AtomicU8, Ordering},
    },
};

use crate::code::ProgramImage;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{CallTarget, ConstructorKind, JitBody, JitInstruction, ScalarTerminator};
use rpds::{HashTrieMapSync, HashTrieSetSync};

use super::{
    BODY_LIMIT, Body, BodyId, CompileResult, JitSnapshot, LOOP, MachineCode, NativeView, SKIP,
    WORK_LIMIT, charge,
    selection::{Selection, relocate},
};

struct Version {
    source: Weak<Body>,
    code: MachineCode,
    targets: Box<[u32]>,
}

#[derive(Default, Clone)]
pub(super) struct Retained {
    entries: HashTrieMapSync<BodyId, Arc<Version>>,
    users: HashTrieMapSync<u32, HashTrieSetSync<BodyId>>,
    pub(super) text: usize,
    pub(super) tables: usize,
}

fn independent(body: &JitBody) -> bool {
    charge(body, WORK_LIMIT).is_some()
        && body.blocks.iter().flat_map(|b| &b.instructions).all(|op| {
            !matches!(
                op,
                JitInstruction::Direct(_) | JitInstruction::Dispatch(_) | JitInstruction::Call(_)
            )
        })
}

fn ordinary_targets(body: &JitBody) -> Option<HashSet<u32>> {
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
    (!slots.is_empty() && slots.len() < BODY_LIMIT).then_some(slots)
}

pub(super) fn loop_counter(body: &JitBody) -> Option<AtomicU8> {
    ordinary_targets(body).map(|_| AtomicU8::new(LOOP))
}

impl Retained {
    pub(super) fn len(&self) -> usize {
        self.entries.size()
    }

    pub(super) fn remove(&mut self, key: &BodyId) -> Option<Weak<Body>> {
        let entry = self.entries.get(key)?.clone();
        for target in &entry.targets {
            let consumers = self.users.get_mut(target).unwrap();
            consumers.remove_mut(key);
            if consumers.is_empty() {
                self.users.remove_mut(target);
            }
        }
        self.entries.remove_mut(key);
        self.text -= entry.code.batch.text;
        self.tables -= entry.code.batch.table_bytes();
        Some(entry.source.clone())
    }

    pub(super) fn invalidate(
        &mut self,
        address: u32,
        reset: &mut Vec<Weak<Body>>,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        if let Some(users) = self.users.get(&address).cloned() {
            for key in &users {
                cancel.check().map_err(|_| "cancelled")?;
                if let Some(body) = self.remove(key) {
                    reset.push(body);
                }
            }
        }
        Ok(())
    }

    pub(super) fn install(&mut self, source: &Arc<Body>, code: &Arc<CompileResult>) {
        let key = source.id;
        let targets = code.origins[1..].to_vec().into_boxed_slice();
        for target in &targets {
            if !self.users.contains_key(target) {
                self.users.insert_mut(*target, Default::default());
            }
            self.users.get_mut(target).unwrap().insert_mut(key);
        }
        let version = Arc::new(Version {
            source: Arc::downgrade(source),
            code: MachineCode {
                batch: code.clone(),
                local: 0,
            },
            targets,
        });
        self.text = self.text.saturating_add(code.text);
        self.tables = self.tables.saturating_add(code.table_bytes());
        self.entries.insert_mut(key, version);
    }
}

impl JitSnapshot {
    pub(super) fn has_rebound(&self, body: &Body) -> bool {
        self.retained.entries.contains_key(&body.id)
    }
}

impl NativeView {
    pub(crate) fn rebound(&self, id: BodyId) -> Option<&MachineCode> {
        let version = self.snapshot.retained.entries.get(&id)?;
        Some(&version.code)
    }
}

impl Selection {
    /// A first request from an escaped definition can arrive after its
    /// address was reused. Compile only the general entry, with no
    /// assumptions about the current occupants of any address.
    pub(super) fn detached(snapshot: &JitSnapshot, root: &Arc<Body>) -> Option<Self> {
        root.sample.store(SKIP, Ordering::Relaxed);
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
            borrowed: vec![],
            retained: true,
        })
    }

    pub(super) fn retained(
        snapshot: &JitSnapshot,
        root: &Arc<Body>,
        program: Option<&ProgramImage>,
    ) -> Option<Self> {
        let hot = root.hot.as_ref()?;
        hot.store(SKIP, Ordering::Relaxed);
        let (mut caller, mut remaining) = {
            let body = &root.input;
            let remaining = charge(body, WORK_LIMIT)?;
            (body.clone(), remaining)
        };

        let mut selected = vec![Arc::downgrade(root)];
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
                    selected.push(Arc::downgrade(body));
                }
            }
        }
        bodies[0] = Some(caller);
        Some(Self {
            selected,
            origins: origins.into_boxed_slice(),
            bodies,
            slots: snapshot.slots,
            borrowed: vec![],
            retained: true,
        })
    }
}
