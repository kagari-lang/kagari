//! Recompile one exact loop against the adopted ordinary slots.
//! Keep its general entry usable while that work runs.
use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::{
        Arc, Mutex, OnceLock, Weak,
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
    nested: OnceLock<bool>,
    versions: Mutex<HashMap<u64, Pin>>,
    // Multiple live loops can use one ordinary slot. Keep its template
    // demand alive without retaining any implementation or publication.
    uses: Box<[(u32, Arc<()>)]>,
}

impl Hot {
    fn new(uses: Box<[(u32, Arc<()>)]>) -> Box<Self> {
        Box::new(Self {
            sample: AtomicU8::new(LOOP),
            nested: OnceLock::new(),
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

#[derive(Clone, Default)]
struct Template {
    users: Weak<()>,
    target: Weak<Body>,
}

#[derive(Default, Clone)]
pub(super) struct Retained {
    entries: HashTrieMapSync<Key, Arc<Version>>,
    expired: Arc<Expired>,
    templates: HashTrieMapSync<u32, Template>,
    users: HashTrieMapSync<u32, HashTrieSetSync<Key>>,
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

impl Retained {
    pub(super) fn register(&mut self, body: &Arc<Body>) {
        // A cancelled draft may be staged again. Its exact loop already
        // owns these leases, but the new destination starts at the prior root.
        if let Some(hot) = body.hot.get() {
            for (slot, lease) in &hot.uses {
                self.template(*slot).users = Arc::downgrade(lease);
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
                let template = self.template(slot);
                let lease = template.users.upgrade().unwrap_or_else(|| {
                    let lease = Arc::new(());
                    template.users = Arc::downgrade(&lease);
                    lease
                });
                (slot, lease)
            })
            .collect();
        body.hot.get_or_init(|| Hot::new(uses));
    }

    fn template(&mut self, slot: u32) -> &mut Template {
        if !self.templates.contains_key(&slot) {
            self.templates.insert_mut(slot, Template::default());
        }
        self.templates.get_mut(&slot).unwrap()
    }

    // An ordinary slot with uniform transport can supply an inline input
    // even when the callee cannot export a standalone unframed entry.
    pub(super) fn bind(&mut self, body: &Arc<Body>, input: Option<&JitBody>) -> bool {
        let Some(LeafExport::Slot(slot)) = body.export else {
            return false;
        };
        if !self.needs(body.export) || !input.is_some_and(independent) {
            return false;
        }
        self.templates.get_mut(&slot).unwrap().target = Arc::downgrade(body);
        true
    }

    pub(super) fn needs(&self, export: Option<LeafExport>) -> bool {
        matches!(export, Some(LeafExport::Slot(slot)) if self.templates.get(&slot).is_some_and(|template| template.users.strong_count() != 0))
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
    // Classify the original plan, never a transient replacement. A loop
    // over independent inputs must remain eligible after an intervening
    // non-inlineable edit. Never walk the graph on each actor invocation.
    pub(super) fn exact_loop(&self) -> bool {
        let (Some(hot), Some(initial)) = (self.hot.get(), self.initial.get()) else {
            return false;
        };
        !*hot.nested.get_or_init(|| {
            initial.entry().assumptions().iter().any(|&i| {
                initial
                    .batch
                    .image
                    .entry(i as usize)
                    .is_some_and(|child| !child.assumptions().is_empty())
            })
        })
    }

    fn key(&self) -> Key {
        (self.group, self.address)
    }
}

impl Snapshot {
    pub(super) fn has_rebound(&self, body: &Body) -> bool {
        self.retained.entries.contains_key(&body.key())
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
            borrowed: vec![],
            retained: true,
        })
    }

    pub(super) fn retained(snapshot: &Snapshot, root: &Arc<Body>) -> Option<Self> {
        let hot = root.hot.get()?;
        hot.sample.store(SKIP, Ordering::Relaxed);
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
                    let slot = site.slot?.index() as u32;
                    let body = snapshot.retained.templates.get(&slot)?.target.upgrade()?;
                    if !snapshot.matches(&body) || snapshot.index.get(body.address).is_none() {
                        return None;
                    }
                    let address = body.address;
                    if let Some(index) = targets.get(&address) {
                        site.target = *index;
                        continue;
                    }
                    if Arc::ptr_eq(&body, root) {
                        return None;
                    }
                    let input = body.input.lock().expect("inline input");
                    let callee = &input.as_deref()?.body;
                    remaining = charge(callee, remaining)?;
                    let mut callee = callee.clone();
                    callee.export_leaf = None;
                    site.target = bodies.len();
                    targets.insert(address, site.target);
                    relocate(&mut callee, site.target, |_| None);
                    bodies.push(Some(callee));
                    origins.push(address);
                    selected.push(Arc::downgrade(&body));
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
