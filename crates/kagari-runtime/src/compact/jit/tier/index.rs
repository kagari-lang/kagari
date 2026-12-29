//! Immutable entry pages and reverse edges for the optimizations that
//! actually survived lowering. Address reuse always removes the old row first.
use super::{Body, BodyId, CompileResult, Cursor, Exports, JitSnapshot, MachineCode, Reset, State};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitLeafBinding, LeafExport};
use rpds::{HashTrieMapSync, HashTrieSetSync};
use rustc_hash::FxBuildHasher;
use std::{
    array,
    collections::HashSet,
    ops::Bound::{Excluded, Unbounded},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const WIDTH: usize = 64;
type Page = [Option<CachedEntry>; WIDTH];

/// A general entry implements the same checked root in every view. Only
/// the current path may rely on mutable facts of this snapshot.
#[derive(Clone)]
pub(super) struct CachedEntry {
    pub(super) code: MachineCode,
    pub(super) current: bool,
}

fn page(id: BodyId) -> (u64, u32) {
    (id.image, id.local / WIDTH as u32)
}

#[derive(Clone, Default)]
pub(super) struct Entries {
    // Page numbers are assigned by the runtime, independent of script keys.
    pages: HashTrieMapSync<(u64, u32), Box<Page>, FxBuildHasher>,
    consumers: HashTrieMapSync<u32, HashTrieSetSync<u32>>,
    allocations: HashTrieMapSync<usize, usize>,
    edges: usize,
    bytes: usize,
    pub(super) text: usize,
    pub(super) count: usize,
    pub(super) detached: usize,
}

impl Entries {
    #[inline]
    pub(super) fn get(&self, id: BodyId) -> Option<&CachedEntry> {
        self.pages.get(&page(id))?[id.local as usize % WIDTH].as_ref()
    }

    pub(super) fn batches(&self) -> usize {
        self.allocations.size()
    }

    pub(super) fn table_bytes(&self) -> usize {
        self.bytes.saturating_add(self.directory_bytes())
    }

    pub(super) fn directory_bytes(&self) -> usize {
        (self.pages.size() * size_of::<Page>()).saturating_add(self.edges * size_of::<u32>())
    }

    fn insert(&mut self, body: &Body, installed: MachineCode) {
        let address = body.address;

        for dependency in installed.dependencies() {
            if !self.consumers.contains_key(&dependency) {
                self.consumers
                    .insert_mut(dependency, HashTrieSetSync::default());
            }
            self.consumers
                .get_mut(&dependency)
                .unwrap()
                .insert_mut(address);
            self.edges += 1;
        }
        self.count += 1;
        self.put(body, installed, true);
    }

    pub(super) fn put(&mut self, body: &Body, code: MachineCode, current: bool) {
        let id = body.id;
        let key = page(id);
        if !self.pages.contains_key(&key) {
            self.pages
                .insert_mut(key, Box::new(array::from_fn(|_| None)));
        }
        self.acquire(&code.batch);
        let prior = self.pages.get_mut(&key).unwrap()[id.local as usize % WIDTH]
            .replace(CachedEntry { code, current });
        if let Some(old) = prior {
            assert!(!old.current);
            self.release(&old.code.batch);
        }
    }

    fn acquire(&mut self, batch: &Arc<CompileResult>) {
        let key = Arc::as_ptr(batch) as usize;
        if let Some(live) = self.allocations.get_mut(&key) {
            *live += 1;
        } else {
            self.allocations.insert_mut(key, 1);
            self.bytes = self.bytes.saturating_add(batch.table_bytes());
            self.text = self.text.saturating_add(batch.text);
        }
    }

    fn evict(&mut self, id: BodyId) -> bool {
        let key = page(id);
        let Some(rows) = self.pages.get_mut(&key) else {
            return false;
        };
        let Some(row) = rows[id.local as usize % WIDTH].take() else {
            return false;
        };
        assert!(!row.current);
        if rows.iter().all(Option::is_none) {
            self.pages.remove_mut(&key);
        }
        self.release(&row.code.batch);
        true
    }

    fn invalidate(&mut self, body: &Body) -> Option<&MachineCode> {
        let address = body.address;
        let row = self.pages.get_mut(&page(body.id))?[body.id.local as usize % WIDTH].as_mut()?;
        if !row.current {
            return None;
        }
        row.current = false;
        for dependency in row.code.dependencies() {
            let users = self
                .consumers
                .get_mut(&dependency)
                .expect("recorded assumption");
            users.remove_mut(&address);
            if users.is_empty() {
                self.consumers.remove_mut(&dependency);
            }
            self.edges -= 1;
        }
        self.count -= 1;
        Some(&row.code)
    }

    fn release(&mut self, batch: &Arc<CompileResult>) {
        let key = Arc::as_ptr(batch) as usize;
        let live = self.allocations.get_mut(&key).unwrap();
        *live -= 1;
        if *live == 0 {
            self.allocations.remove_mut(&key);
            self.bytes -= batch.table_bytes();
            self.text -= batch.text;
        }
    }
}

impl Cursor {
    /// A full cache must still admit cleanup without another edit. The
    /// single worker scans outside the writer lock, then checks its base.
    pub(super) fn reclaim(&self, state: &Arc<State>, prior: &Arc<JitSnapshot>, clock: &AtomicU64) {
        if prior.detached.is_empty() {
            return;
        }
        let mut next = (**prior).clone();
        next.prune(64, &CancellationToken::default())
            .expect("private token");
        let current = self.current.lock().expect("publication");
        if current.as_ptr() != Arc::as_ptr(state) || !Arc::ptr_eq(&state.read(), prior) {
            return;
        }
        let removed = next.detached.size() != prior.detached.size();
        if removed {
            let Some(generation) = clock.load(Ordering::Relaxed).checked_add(1) else {
                return state.fail("tiered publication counter exhausted");
            };
            next.cutoff = generation;
        }
        let cutoff = next.cutoff;
        *state.latest.lock().expect("worker reclamation") = Arc::new(next);
        if removed {
            clock.store(cutoff, Ordering::Release);
        }
    }
}

impl JitSnapshot {
    pub(super) fn admits(&self, body: &Arc<Body>) -> bool {
        self.matches(body)
            || (body.owner.strong_count() != 0
                && self
                    .detached
                    .get(&body.id)
                    .is_some_and(|old| Arc::ptr_eq(old, body)))
    }

    fn prune(&mut self, limit: usize, cancel: &CancellationToken) -> Result<(), &'static str> {
        if self.detached.is_empty() {
            return Ok(());
        }
        let start = self.inspected.map_or(Unbounded, Excluded);
        let prior = self.detached.clone();
        for (&id, body) in prior
            .range((start, Unbounded))
            .chain(prior.iter())
            .take(limit.min(prior.size()))
        {
            cancel.check().map_err(|_| "cancelled")?;
            self.inspected = Some(id);
            if body.owner.strong_count() == 0 {
                self.retained.remove(&id);
                if self.index.evict(id) {
                    self.index.detached -= 1;
                }
                self.detached.remove_mut(&id);
            }
        }
        Ok(())
    }

    /// Resolve the transitive closure before detaching any edges, including
    /// those of mutually recursive entries. A surviving body can still use
    /// the general entry owned by its exact definition.
    pub(super) fn invalidate(
        &mut self,
        retired: &[u32],
        cancel: &CancellationToken,
    ) -> Result<Reset, &'static str> {
        self.prune(retired.len().saturating_add(64), cancel)?;
        let mut pending = retired.to_vec();
        let mut visited = HashSet::new();
        let mut reset = Reset::default();
        while let Some(address) = pending.pop() {
            cancel.check().map_err(|_| "cancelled")?;
            if !visited.insert(address) {
                continue;
            }
            if let Some(users) = self.index.consumers.get(&address) {
                for &user in users {
                    cancel.check().map_err(|_| "cancelled")?;
                    pending.push(user);
                }
            }
            self.retained
                .invalidate(address, &mut reset.retained, cancel)?;
            if let Some(Some(body)) = self.inputs.get(address as usize)
                && let Some(entry) = self.index.invalidate(body)
            {
                let exports = Arc::make_mut(self.exports.as_mut().unwrap());
                exports.bind(body, entry, None);
                reset.active.push(body.clone());
            }
        }
        for &address in retired {
            cancel.check().map_err(|_| "cancelled")?;
            if let Some(Some(body)) = self.inputs.get(address as usize) {
                if body.owner.strong_count() != 0 {
                    if self.index.get(body.id).is_some() {
                        self.index.detached += 1;
                    }
                    self.detached.insert_mut(body.id, body.clone());
                } else {
                    self.index.evict(body.id);
                }
            }
            if (address as usize) < self.inputs.len() {
                self.inputs.set_mut(address as usize, None);
            }
        }
        Ok(reset)
    }

    pub(super) fn install(
        &mut self,
        batch: &Arc<CompileResult>,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        let exports = Arc::make_mut(self.exports.get_or_insert_with(Arc::default));
        for (local, &address) in batch.origins[..batch.published].iter().enumerate() {
            cancel.check().map_err(|_| "cancelled")?;
            let Some(entry) = batch.image.entry(local) else {
                continue;
            };
            let installed = MachineCode {
                batch: batch.clone(),
                local,
            };
            let body = self.inputs[address as usize]
                .as_ref()
                .expect("projected destination");
            if entry.leaf().is_some() {
                exports.bind(body, &installed, Some(self.slots));
            }
            self.index.insert(body, installed);
        }
        Ok(())
    }
}

impl Exports {
    fn bind(&mut self, body: &Body, installed: &MachineCode, slots: Option<usize>) {
        let Some((function, stack)) = installed.entry().leaf() else {
            return;
        };
        // Only distinct live stack bounds matter. A removed outlier
        // must not disable every smaller binding in future activations.
        if slots.is_some() {
            if let Some(count) = self.stacks.get_mut(&stack) {
                *count += 1;
            } else {
                self.stacks.insert_mut(stack, 1);
                self.peak = self.peak.max(stack);
            }
        } else {
            let count = self.stacks.get_mut(&stack).unwrap();
            *count -= 1;
            if *count == 0 {
                self.stacks.remove_mut(&stack);
                self.peak = self.stacks.last().map_or(0, |(&peak, _)| peak);
            }
        }
        let id = body.id.image;
        let (target, slot, count, signature) = match body.input.export_leaf.expect("validated leaf")
        {
            LeafExport::Slot(slot) => (
                &mut self.leaves,
                slot as usize,
                slots.unwrap_or_default() + 1,
                0,
            ),
            LeafExport::Closure { tag, signature, .. } => {
                if !self.closures.contains_key(&id) {
                    self.closures.insert_mut(id, Default::default());
                }
                let table = self.closures.get_mut(&id).unwrap();
                self.closure_bytes -= table.table_bytes();
                (table, tag as usize, usize::from(tag) + 2, signature)
            }
        };
        if slots.is_some() {
            target.set(
                slot,
                count,
                JitLeafBinding {
                    function: Some(function),
                    body: body.address,
                    signature,
                },
            );
        } else {
            target.clear(slot);
        }
        if signature != 0 {
            self.closure_bytes += target.table_bytes();
            if target.is_empty() {
                self.closures.remove_mut(&id);
            }
        }
    }
}
