//! Immutable entry pages and reverse edges for the optimizations that
//! actually survived lowering. Address reuse always removes the old row first.
use super::{Batch, Body, Exports, Installed, Reset, Snapshot};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitLeafBinding, LeafExport};
use rpds::{HashTrieMapSync, HashTrieSetSync};
use rustc_hash::FxBuildHasher;
use std::{array, collections::HashSet, sync::Arc};

const WIDTH: usize = 64;
type Page = [Option<Installed>; WIDTH];

#[derive(Clone, Default)]
pub(super) struct Entries {
    // Page numbers are assigned by the runtime, independent of script keys.
    pages: HashTrieMapSync<u32, Box<Page>, FxBuildHasher>,
    consumers: HashTrieMapSync<u32, HashTrieSetSync<u32>>,
    allocations: HashTrieMapSync<usize, usize>,
    edges: usize,
    bytes: usize,
    pub(super) text: usize,
    pub(super) count: usize,
}

impl Entries {
    #[inline]
    pub(super) fn get(&self, address: u32) -> Option<&Installed> {
        self.pages.get(&(address / WIDTH as u32))?[address as usize % WIDTH].as_ref()
    }

    pub(super) fn consumed(&self, address: u32) -> bool {
        self.consumers.contains_key(&address)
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

    fn insert(&mut self, address: u32, installed: Installed) {
        let page = address / WIDTH as u32;
        if !self.pages.contains_key(&page) {
            self.pages
                .insert_mut(page, Box::new(array::from_fn(|_| None)));
        }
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
        self.acquire(&installed.batch);
        self.count += 1;
        self.pages.get_mut(&page).unwrap()[address as usize % WIDTH] = Some(installed);
    }

    fn acquire(&mut self, batch: &Arc<Batch>) {
        let key = Arc::as_ptr(batch) as usize;
        if let Some(live) = self.allocations.get_mut(&key) {
            *live += 1;
        } else {
            self.allocations.insert_mut(key, 1);
            self.bytes = self.bytes.saturating_add(batch.table_bytes());
            self.text = self.text.saturating_add(batch.text);
        }
    }

    fn remove(&mut self, address: u32) -> Option<Installed> {
        let key = address / WIDTH as u32;
        let page = self.pages.get_mut(&key)?;
        let row = page[address as usize % WIDTH].take()?;
        if page.iter().all(Option::is_none) {
            self.pages.remove_mut(&key);
        }
        for dependency in row.dependencies() {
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
        self.release(&row.batch);
        self.count -= 1;
        Some(row)
    }

    fn release(&mut self, batch: &Arc<Batch>) {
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

impl Snapshot {
    /// Resolve the transitive closure before detaching any edges, including
    /// those of mutually recursive entries. A surviving body can still use
    /// the general entry owned by its exact definition.
    pub(super) fn invalidate(
        &mut self,
        retired: &[u32],
        cancel: &CancellationToken,
    ) -> Result<Reset, &'static str> {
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
            if let Some(entry) = self.index.remove(address) {
                let body = self.inputs[address as usize]
                    .as_ref()
                    .expect("installed destination");
                let exports = Arc::make_mut(self.exports.as_mut().unwrap());
                exports.bind(body, &entry, None);
                reset.active.push(body.clone());
            }
        }
        for &address in retired {
            cancel.check().map_err(|_| "cancelled")?;
            if let Some(Some(body)) = self.inputs.get(address as usize)
                && let Some(initial) = body.initial.get()
            {
                self.index.release(&initial.batch);
            }
            if (address as usize) < self.inputs.len() {
                self.inputs.set_mut(address as usize, None);
            }
        }
        Ok(reset)
    }

    pub(super) fn install(
        &mut self,
        batch: &Arc<Batch>,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        let exports = Arc::make_mut(self.exports.get_or_insert_with(Arc::default));
        for (local, &address) in batch.origins[..batch.published].iter().enumerate() {
            cancel.check().map_err(|_| "cancelled")?;
            let Some(entry) = batch.image.entry(local) else {
                continue;
            };
            let installed = Installed {
                batch: batch.clone(),
                local,
            };
            let body = self.inputs[address as usize]
                .as_ref()
                .expect("projected destination");
            if entry.leaf().is_some() {
                exports.bind(body, &installed, Some(self.slots));
            }
            // The first general entry remains executable even after the
            // active shortcut is detached. Count its allocation once while
            // either the entry page or an installed definition uses it.
            // Restaging a cancelled eager draft rebuilds the index from
            // its predecessor. This same initial batch needs its own
            // reference in each new index, even if the body was prepared.
            if body
                .initial
                .get()
                .is_none_or(|entry| Arc::ptr_eq(&entry.batch, batch))
            {
                self.index.acquire(batch);
            }
            self.index.insert(address, installed);
        }
        Ok(())
    }
}

impl Exports {
    fn bind(&mut self, body: &Body, installed: &Installed, slots: Option<usize>) {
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
        let id = body.group;
        let (target, slot, count, signature) = match body.export.expect("validated leaf") {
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
