//! A retained loop may expand independent unframed leaves of the adopted
//! slot directory. Keep the general entry usable while that work runs.
use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU8, Ordering},
    },
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    CallTarget, ConstructorKind, JitBody, JitInstruction, LeafExport, ScalarTerminator,
};
use rpds::{HashTrieMapSync, HashTrieSetSync};

use super::{
    BODY_LIMIT, Batch, Body, Installed, LOOP, SKIP, Snapshot, View, WORK_LIMIT, charge,
    selection::{Selection, relocate},
};

type Key = (u64, u32);
type Expired = Mutex<HashSet<Key>>;

#[derive(Debug)]
struct Pin {
    _batch: Arc<Batch>,
    key: Key,
    expired: Weak<Expired>,
}

/// A hot template belongs to the exact definition. A machine instance
/// lives only while both the definition and a selecting view survive.
#[derive(Debug)]
pub(super) struct Hot {
    pub(super) sample: AtomicU8,
    versions: Mutex<HashMap<u64, Pin>>,
    // Multiple live loops can use one ordinary slot. Keep its template
    // demand alive without retaining any implementation or publication.
    uses: Box<[(u32, Arc<()>)]>,
}

impl Hot {
    fn new(uses: Box<[(u32, Arc<()>)]>) -> Box<Self> {
        Box::new(Self {
            sample: AtomicU8::new(LOOP),
            versions: Mutex::default(),
            uses,
        })
    }
}

impl Drop for Hot {
    fn drop(&mut self) {
        // No lookup of a publication from GC or a retiring machine frame.
        // The next writer reclaims just these unreachable index rows.
        for pin in self.versions.get_mut().unwrap().values() {
            if let Some(expired) = pin.expired.upgrade() {
                expired.lock().unwrap().insert(pin.key);
            }
        }
    }
}

struct Version {
    source: Weak<Body>,
    code: Weak<Batch>,
    generation: u64,
    targets: Box<[u32]>,
    text: usize,
    tables: usize,
}

impl Drop for Version {
    fn drop(&mut self) {
        if let Some(body) = self.source.upgrade() {
            let hot = body.hot.get().unwrap();
            let retired = hot
                .versions
                .lock()
                .expect("exact loop")
                .remove(&self.generation);
            drop(retired);
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Retained {
    entries: HashTrieMapSync<Key, Arc<Version>>,
    expired: Arc<Expired>,
    templates: HashTrieMapSync<u32, Weak<()>>,
    users: HashTrieMapSync<u32, HashTrieSetSync<Key>>,
    pub(super) text: usize,
    pub(super) tables: usize,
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
                JitInstruction::Dispatch(_)
                | JitInstruction::Primitive { .. }
                | JitInstruction::Allocate(_) => return None,
                _ => {}
            }
        }
    }
    (!slots.is_empty() && slots.len() < BODY_LIMIT).then_some(slots)
}

impl Retained {
    pub(super) fn register(&mut self, body: &Arc<Body>) {
        // A cancelled draft may be staged again. Its exact loop already
        // owns these leases, but the new destination starts at the prior root.
        if let Some(hot) = body.hot.get() {
            for (slot, lease) in &hot.uses {
                self.templates.insert_mut(*slot, Arc::downgrade(lease));
            }
            return;
        }
        let input = body.input.lock().expect("loop projection");
        let Some(slots) = input.as_deref().and_then(|p| ordinary_targets(&p.body)) else {
            return;
        };
        let uses = slots
            .into_iter()
            .map(|slot| {
                let lease = self
                    .templates
                    .get(&slot)
                    .and_then(Weak::upgrade)
                    .unwrap_or_else(|| {
                        let lease = Arc::new(());
                        self.templates.insert_mut(slot, Arc::downgrade(&lease));
                        lease
                    });
                (slot, lease)
            })
            .collect();
        body.hot.get_or_init(|| Hot::new(uses));
    }

    pub(super) fn needs(&self, export: Option<LeafExport>) -> bool {
        matches!(export, Some(LeafExport::Slot(slot)) if self.templates.get(&slot).is_some_and(|owners| owners.strong_count() != 0))
    }

    pub(super) fn len(&self) -> usize {
        self.entries.size()
    }

    fn remove(&mut self, key: &Key) -> Option<Weak<Body>> {
        let entry = self.entries.get(key)?.clone();
        for target in &entry.targets {
            let consumers = self.users.get_mut(target).unwrap();
            consumers.remove_mut(key);
            if consumers.is_empty() {
                self.users.remove_mut(target);
            }
        }
        self.entries.remove_mut(key);
        self.text -= entry.text;
        self.tables -= entry.tables;
        Some(entry.source.clone())
    }

    pub(super) fn prune(snapshot: &mut Arc<Snapshot>) {
        let expired = mem::take(&mut *snapshot.retained.expired.lock().unwrap());
        if !expired.is_empty() {
            let retained = &mut Arc::make_mut(snapshot).retained;
            for key in expired {
                retained.remove(&key);
            }
        }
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

    pub(super) fn install(&mut self, source: &Arc<Body>, code: &Arc<Batch>, rebound: bool) {
        let hot = source.hot.get_or_init(|| Hot::new(Box::default()));
        let key = source.key();
        let targets = if rebound {
            code.origins[1..].to_vec().into_boxed_slice()
        } else {
            Box::default()
        };
        for target in &targets {
            if !self.users.contains_key(target) {
                self.users.insert_mut(*target, Default::default());
            }
            self.users.get_mut(target).unwrap().insert_mut(key);
        }
        let version = Arc::new(Version {
            source: Arc::downgrade(source),
            code: Arc::downgrade(code),
            targets,
            generation: code.generation,
            text: code.text,
            tables: code.table_bytes(),
        });
        self.text = self.text.saturating_add(version.text);
        self.tables = self.tables.saturating_add(version.tables);
        hot.versions.lock().expect("exact loop").insert(
            code.generation,
            Pin {
                _batch: code.clone(),
                key,
                expired: Arc::downgrade(&self.expired),
            },
        );
        self.entries.insert_mut(key, version);
    }
}

impl Body {
    fn key(&self) -> Key {
        (self.group, self.address)
    }
}

impl View {
    pub(crate) fn rebound(&self, body: &Body) -> Option<Installed> {
        body.hot.get()?;
        let version = self.snapshot.retained.entries.get(&body.key())?;
        if version.targets.is_empty() {
            return None;
        }
        Some(Installed {
            batch: version.code.upgrade()?,
            local: 0,
        })
    }
}

impl Selection {
    /// A first request from an escaped definition can arrive after its
    /// address was reused. Compile only the general entry, with no
    /// assumptions about the current occupants of any address.
    pub(super) fn detached(snapshot: &Snapshot, root: &Arc<Body>) -> Option<Self> {
        root.sample.store(SKIP, Ordering::Relaxed);
        let input = root.input.lock().expect("detached projection");
        let body = &input.as_deref()?.body;
        charge(body, WORK_LIMIT)?;
        let mut caller = body.clone();
        caller.export_leaf = None;
        relocate(&mut caller, 0, |_| Some(1));
        Some(Self {
            selected: vec![Arc::downgrade(root)],
            origins: Box::new([root.address, u32::MAX]),
            bodies: vec![Some(caller), None],
            slots: snapshot.slots,
            retained: true,
        })
    }

    pub(super) fn retained(snapshot: &Snapshot, root: &Arc<Body>) -> Option<Self> {
        if snapshot.retained.entries.contains_key(&root.key()) {
            return None;
        }
        let hot = root.hot.get()?;
        hot.sample.store(SKIP, Ordering::Relaxed);
        let Some(exports) = snapshot.exports.as_ref() else {
            hot.sample.store(LOOP, Ordering::Relaxed);
            return None;
        };
        let (mut caller, mut remaining) = {
            let input = root.input.lock().expect("exact projection");
            let body = &input.as_deref()?.body;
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
                    let Some(address) = exports.leaves.body(site.slot?.index()) else {
                        hot.sample.store(LOOP, Ordering::Relaxed);
                        return None;
                    };
                    if let Some(index) = targets.get(&address) {
                        site.target = *index;
                        continue;
                    }
                    let body = snapshot.body(address)?;
                    if Arc::ptr_eq(body, root) {
                        return None;
                    }
                    let input = body.input.lock().expect("leaf projection");
                    let leaf = &input.as_deref()?.body;
                    remaining = charge(leaf, remaining)?;
                    if leaf.blocks.iter().flat_map(|b| &b.instructions).any(|op| {
                        matches!(
                            op,
                            JitInstruction::Direct(_)
                                | JitInstruction::Dispatch(_)
                                | JitInstruction::Call(_)
                        )
                    }) {
                        return None;
                    }
                    let mut leaf = leaf.clone();
                    leaf.export_leaf = None;
                    site.target = bodies.len();
                    targets.insert(address, site.target);
                    relocate(&mut leaf, site.target, |_| None);
                    bodies.push(Some(leaf));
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
            retained: true,
        })
    }
}
