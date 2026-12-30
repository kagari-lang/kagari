//! One reverse index for final consumers. Only publication touches it.
use super::{
    Body, BodyId, CompileResult, Cursor, Exports, JitSnapshot, LOOP, MachineCode, NativeView,
    RECOVERY_WORK, Reset, State,
};
use crate::code::{
    BodyIndex,
    patch::{ChangedFacts, Dependency},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    Assumption, JitLeafBinding, LeafExport,
    origins::{Function, Transition},
};
use rpds::{HashTrieMapSync, HashTrieSetSync};
use rustc_hash::FxBuildHasher;
use std::{
    collections::HashSet,
    mem,
    ops::Bound::{Excluded, Unbounded},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone)]
struct Rebound {
    code: MachineCode,
    facts: Box<[Dependency]>,
}

/// A superseded eager entry or a projection cut. Neither is evidence
/// for executing optimized code. Only exceptional rows need this storage.
#[derive(Clone)]
struct Recovery {
    foreground: Option<MachineCode>,
    // Some(empty) means one of the omitted inputs has changed.
    omitted: Option<Box<[Dependency]>>,
}

/// General entry plus the optimized alternatives admitted by this view.
/// A rebound implementation carries its own zero-credit proof.
#[derive(Clone)]
pub(super) struct CachedEntry {
    pub(super) code: MachineCode,
    pub(super) current: Option<Box<[Dependency]>>,
    address: u32,
    recovery: Option<Box<Recovery>>,
    rebound: Option<Box<Rebound>>,
}

impl CachedEntry {
    fn omitted(&self) -> Option<&[Dependency]> {
        self.recovery.as_ref()?.omitted.as_deref()
    }

    fn foreground(&self) -> Option<&MachineCode> {
        self.recovery.as_ref()?.foreground.as_ref()
    }

    pub(super) fn satisfies(&self, exact: bool) -> bool {
        if !exact && self.omitted() == Some(&[]) {
            return false;
        }
        (exact && self.rebound.is_some())
            || (self.current.is_some() && (!exact || self.code.entry().allows_retained_current()))
    }

    pub(super) fn rebound(&self) -> Option<&MachineCode> {
        self.rebound.as_ref().map(|entry| &entry.code)
    }

    // In an eager installation the foreground directory is already
    // admitted. Bound the extra worker rows without scanning it. Charge
    // each worker use as if it owned its own reverse key and allocation row.
    fn worker_bytes(&self) -> usize {
        let evidence = |count: usize| {
            size_of::<(usize, usize)>().saturating_add(count.saturating_mul(
                size_of::<(Dependency, BodyId)>()
                    + size_of::<(Dependency, HashTrieSetSync<BodyId>)>(),
            ))
        };
        let mut bytes: usize = 0;
        if self.code.batch.live.is_some() {
            bytes = size_of::<(BodyId, CachedEntry)>()
                .saturating_add(evidence(self.current.as_deref().map_or(0, <[_]>::len)));
        }
        if self.recovery.is_some() {
            bytes = bytes
                .saturating_add(size_of::<Recovery>())
                .saturating_add(evidence(self.omitted().map_or(0, <[_]>::len)));
        }
        if let Some(rebound) = &self.rebound {
            bytes = bytes
                .saturating_add(size_of::<Rebound>())
                .saturating_add(evidence(rebound.facts.len()));
        }
        bytes
    }

    fn dependencies(&self) -> impl Iterator<Item = Dependency> + '_ {
        self.current
            .iter()
            .flatten()
            .chain(self.rebound.iter().flat_map(|r| &r.facts))
            .chain(self.omitted().unwrap_or_default())
            .copied()
    }
}

#[derive(Clone, Default)]
pub(super) struct Entries {
    rows: HashTrieMapSync<BodyId, CachedEntry, FxBuildHasher>,
    consumers: HashTrieMapSync<Dependency, HashTrieSetSync<BodyId>>,
    allocations: HashTrieMapSync<usize, usize>,
    returns: HashTrieMapSync<usize, Arc<CompileResult>, FxBuildHasher>,
    // Successful Tiered singletons that omitted callees during a split.
    pub(super) isolated: HashTrieSetSync<BodyId>,
    proofs: usize,
    pub(super) worker_bytes: usize,
    bytes: usize,
    pub(super) text: usize,
    pub(super) count: usize,
    pub(super) detached: usize,
}

impl NativeView {
    /// Resolve an absolute return PC under this frozen lease, never the latest
    /// publication. Exact keys avoid both range-iterator allocation and any
    /// assumption that a batch occupies one contiguous address interval.
    pub(crate) fn return_site(&self, pc: usize) -> Option<(&Function, Transition)> {
        self.snapshot.index.returns.get(&pc)?.image.return_site(pc)
    }
}

impl CompileResult {
    fn return_pcs(&self) -> impl Iterator<Item = usize> + '_ {
        self.image.functions().iter().flat_map(|function| {
            function
                .returns
                .iter()
                .map(|site| function.start + site.offset as usize)
        })
    }
}

impl Entries {
    #[inline]
    pub(super) fn get(&self, id: BodyId) -> Option<&CachedEntry> {
        self.rows.get(&id)
    }

    pub(super) fn batches(&self) -> usize {
        self.allocations.size()
    }

    pub(super) fn table_bytes(&self) -> usize {
        self.bytes.saturating_add(self.directory_bytes())
    }

    pub(super) fn dependency_bytes(&self) -> usize {
        self.proofs.saturating_add(
            self.consumers
                .size()
                .saturating_mul(size_of::<(Dependency, HashTrieSetSync<BodyId>)>()),
        )
    }

    pub(super) fn directory_bytes(&self) -> usize {
        self.rows
            .size()
            .saturating_mul(size_of::<(BodyId, CachedEntry)>())
            .saturating_add(
                self.allocations
                    .size()
                    .saturating_mul(size_of::<(usize, usize)>()),
            )
            .saturating_add(self.isolated.size().saturating_mul(size_of::<BodyId>()))
            .saturating_add(self.dependency_bytes())
    }

    fn insert(&mut self, id: BodyId, row: CachedEntry) -> Result<(), &'static str> {
        debug_assert!(!self.rows.contains_key(&id));
        self.worker_bytes = self.worker_bytes.saturating_add(row.worker_bytes());
        for fact in row.dependencies() {
            if !self.consumers.contains_key(&fact) {
                self.consumers.insert_mut(fact, HashTrieSetSync::default());
            }
            let users = self.consumers.get_mut(&fact).unwrap();
            let previous = users.size();
            users.insert_mut(id);
            self.proofs +=
                size_of::<Dependency>() + (users.size() - previous) * size_of::<BodyId>();
        }
        self.acquire(&row.code.batch)?;
        if row.recovery.is_some() {
            self.proofs += size_of::<Recovery>();
        }
        if let Some(code) = row.foreground() {
            self.acquire(&code.batch)?;
        }
        if let Some(rebound) = &row.rebound {
            self.acquire(&rebound.code.batch)?;
            self.proofs += size_of::<Rebound>();
        }
        self.count += usize::from(row.current.is_some() || row.rebound.is_some());
        self.rows.insert_mut(id, row);
        Ok(())
    }

    fn remove(&mut self, id: BodyId) -> bool {
        let Some(row) = self.rows.get(&id) else {
            return false;
        };
        self.worker_bytes -= row.worker_bytes();
        for fact in row.dependencies() {
            // Both alternatives may consume the same binding.
            if let Some(users) = self.consumers.get_mut(&fact) {
                if users.remove_mut(&id) {
                    self.proofs -= size_of::<BodyId>();
                }
                if users.is_empty() {
                    self.consumers.remove_mut(&fact);
                }
            }
            self.proofs -= size_of::<Dependency>();
        }
        self.count -= usize::from(row.current.is_some() || row.rebound.is_some());
        let batch = row.code.batch.clone();
        if row.recovery.is_some() {
            self.proofs -= size_of::<Recovery>();
        }
        let foreground = row.foreground().map(|c| c.batch.clone());
        let rebound = row.rebound().map(|r| r.batch.clone());
        self.rows.remove_mut(&id);
        self.release(&batch);
        if let Some(foreground) = foreground {
            self.release(&foreground);
        }
        if let Some(rebound) = rebound {
            self.release(&rebound);
            self.proofs -= size_of::<Rebound>();
        }
        true
    }

    pub(super) fn put(
        &mut self,
        body: &Body,
        code: MachineCode,
        current: Option<Box<[Dependency]>>,
        omitted: &[Dependency],
    ) -> Result<(), &'static str> {
        let old = self.get(body.id);
        let foreground = old
            .and_then(|row| {
                row.foreground()
                    .or_else(|| (row.code.batch.generation == 0).then_some(&row.code))
            })
            .cloned();
        let recovery = (foreground.is_some() || !omitted.is_empty()).then(|| {
            Box::new(Recovery {
                foreground,
                omitted: (!omitted.is_empty()).then(|| omitted.into()),
            })
        });
        let rebound = old.and_then(|old| {
            old.rebound
                .as_ref()
                .filter(|_| current.is_none() || !code.entry().allows_retained_current())
                .cloned()
        });
        self.remove(body.id);
        self.insert(
            body.id,
            CachedEntry {
                code,
                current,
                address: body.address,
                recovery,
                rebound,
            },
        )
    }

    fn acquire(&mut self, batch: &Arc<CompileResult>) -> Result<(), &'static str> {
        let key = Arc::as_ptr(batch) as usize;
        if let Some(live) = self.allocations.get_mut(&key) {
            *live += 1;
        } else {
            for pc in batch.return_pcs() {
                if self.returns.contains_key(&pc) {
                    return Err("ambiguous native return PC");
                }
                self.returns.insert_mut(pc, batch.clone());
            }
            self.allocations.insert_mut(key, 1);
            self.bytes = self.bytes.saturating_add(batch.table_bytes());
            self.text = self.text.saturating_add(batch.text);
        }
        Ok(())
    }

    fn release(&mut self, batch: &Arc<CompileResult>) {
        let key = Arc::as_ptr(batch) as usize;
        let live = self.allocations.get_mut(&key).unwrap();
        *live -= 1;
        if *live == 0 {
            for pc in batch.return_pcs() {
                self.returns.remove_mut(&pc);
            }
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
        let removed = next.detached.size() != prior.detached.size();
        let current = self.current.lock().expect("publication");
        if current.as_ptr() != Arc::as_ptr(state) || !Arc::ptr_eq(&state.read(), prior) {
            return;
        }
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
                if self.index.remove(id) {
                    self.index.detached -= 1;
                }
                self.detached.remove_mut(&id);
            }
        }
        Ok(())
    }

    /// Traverse only private implementations in this artifact. A folded
    /// input already reports the exact proofs used by its consumer. Its
    /// own public optimization choices must not extend that proof.
    fn dependencies(
        &self,
        root: &Body,
        code: &MachineCode,
        cancel: &CancellationToken,
    ) -> Result<Option<Box<[Dependency]>>, &'static str> {
        if code.entry().assumptions().is_empty() {
            return Ok(Some(Box::default()));
        }
        let mut pending = vec![code.local];
        let mut seen = HashSet::new();
        let mut facts = HashSet::new();
        // Bound expansion relative to this root's own emitted evidence.
        // Unrelated components cannot affect admission. A private ring
        // cannot amplify the evidence quadratically.
        const PROOF_FANOUT: usize = 32;
        let mut remaining = code
            .entry()
            .assumptions()
            .len()
            .saturating_mul(PROOF_FANOUT)
            .min(RECOVERY_WORK);
        while let Some(local) = pending.pop() {
            if !seen.insert(local) {
                continue;
            }
            let Some(entry) = code.batch.image.entry(local) else {
                continue;
            };
            for &use_site in entry.assumptions() {
                cancel.check().map_err(|_| "cancelled")?;
                let Some(left) = remaining.checked_sub(1) else {
                    return Ok(None);
                };
                remaining = left;
                let input = use_site.input() as usize;
                let source = if input == code.local {
                    root
                } else {
                    let Some(source) = self.body(code.batch.origins[input]) else {
                        return Ok(None);
                    };
                    source
                };
                if let Assumption::Receivers { pc, .. } = use_site {
                    let Some(view) = source.owner.upgrade().and_then(|unit| {
                        unit.body(BodyIndex::new(source.id.local))?
                            .receiver_view(pc)
                    }) else {
                        return Ok(None);
                    };
                    facts.insert(Dependency::Receivers(view));
                } else {
                    if let Some(slot) = source.slot {
                        facts.insert(Dependency::Binding(slot));
                    } else if source.id != root.id {
                        // A predicted arm can belong to a different factory.
                        // Its short dispatch tag can be recycled on retirement.
                        facts.insert(Dependency::Definition(source.id));
                    }
                    if matches!(use_site, Assumption::Private(_)) {
                        pending.push(input);
                    }
                }
            }
        }
        Ok(Some(facts.into_iter().collect()))
    }

    pub(super) fn install_rebound(
        &mut self,
        root: &Body,
        batch: &Arc<CompileResult>,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        let code = MachineCode {
            batch: batch.clone(),
            local: 0,
        };
        let facts = self
            .dependencies(root, &code, cancel)?
            .ok_or("retained proof exceeds the work budget")?;
        let mut row = self
            .index
            .get(root.id)
            .ok_or("missing general entry")?
            .clone();
        self.index.remove(root.id);
        row.rebound = Some(Box::new(Rebound { code, facts }));
        self.index.insert(root.id, row)
    }

    pub(super) fn invalidate(
        &mut self,
        changes: &ChangedFacts,
        tiered: bool,
        cancel: &CancellationToken,
    ) -> Result<Reset, &'static str> {
        // In addition to covering new arrivals, advance by at least
        // another batch through the backlog. Alternating lagging readers
        // can otherwise keep a sweep chasing the growing live tail.
        self.prune(
            changes.retired.len().saturating_mul(2).saturating_add(64),
            cancel,
        )?;
        // Only partial singletons need a fresh attempt at the next edit.
        // Reopen their full context even after an unrelated edit.
        let isolated = mem::take(&mut self.index.isolated);
        let mut affected = HashSet::new();
        for &id in &isolated {
            cancel.check().map_err(|_| "cancelled")?;
            affected.insert(id);
        }
        for fact in &changes.facts {
            cancel.check().map_err(|_| "cancelled")?;
            if let Some(users) = self.index.consumers.get(fact) {
                for &user in users {
                    cancel.check().map_err(|_| "cancelled")?;
                    affected.insert(user);
                }
            }
        }
        for &(id, _) in &changes.retired {
            cancel.check().map_err(|_| "cancelled")?;
            affected.remove(&id);
        }
        let mut reset = Reset::default();
        for (id, retired) in changes
            .retired
            .iter()
            .map(|&(id, _)| (id, true))
            .chain(affected.into_iter().map(|id| (id, false)))
        {
            cancel.check().map_err(|_| "cancelled")?;
            let Some(row) = self.index.get(id) else {
                continue;
            };
            let body = self
                .inputs
                .get(row.address as usize)
                .and_then(Option::as_ref)
                .filter(|body| body.id == id)
                .or_else(|| self.detached.get(&id))
                .expect("cached projection");
            let changed = |facts: &[Dependency]| facts.iter().any(|f| changes.facts.contains(f));
            let current = row
                .current
                .as_ref()
                .filter(|facts| !retired && !isolated.contains(&id) && !changed(facts));
            let rebound = row
                .rebound
                .as_ref()
                .filter(|v| !retired && !changed(&v.facts));
            let discard = tiered
                && !retired
                && current.is_none()
                && rebound.is_none()
                && row.code.batch.live.is_some()
                && self.matches(body);
            if discard || row.current.is_some() && current.is_none() {
                if row.current.is_some() && row.code.entry().leaf().is_some() {
                    Arc::make_mut(self.exports.as_mut().unwrap()).bind(body, &row.code, None);
                }
                reset.active.push(body.clone());
            } else if row.omitted().is_some_and(changed) {
                // Wake this caller without revoking its valid current
                // entry or leaf. No ordinary call site is a proof here.
                reset.active.push(body.clone());
            } else if row.rebound.is_some() && rebound.is_none() {
                reset.retained.push(body.clone());
            }
            // A dormant caller cannot reclaim its own allocation on demand.
            // Remove only active worker rows with no surviving optimization.
            if discard {
                self.index.remove(id);
                continue;
            }
            let mut row = CachedEntry {
                recovery: row.recovery.clone(),
                code: row.code.clone(),
                address: row.address,
                current: current.cloned(),
                rebound: rebound.cloned(),
            };
            if row.current.is_none() {
                if let Some(original) = row.recovery.take().and_then(|r| r.foreground) {
                    row.code = original;
                }
            } else if let Some(recovery) = &mut row.recovery
                && recovery.omitted.as_deref().is_some_and(changed)
            {
                recovery.omitted = Some(Box::default());
            }
            self.index.remove(id);
            self.index.insert(id, row)?;
        }
        for &(id, address) in &changes.retired {
            cancel.check().map_err(|_| "cancelled")?;
            if let Some(Some(body)) = self.inputs.get(address as usize) {
                assert_eq!(body.id, id);
                if body.owner.strong_count() != 0 {
                    if self.index.get(id).is_some() {
                        self.index.detached += 1;
                    }
                    self.detached.insert_mut(id, body.clone());
                } else {
                    self.index.remove(id);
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
        omitted: &[Dependency],
        cancel: &CancellationToken,
    ) -> Result<bool, &'static str> {
        let mut wrote = false;
        self.exports.get_or_insert_with(Arc::default);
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
            let facts = self.dependencies(body, &installed, cancel)?;
            if facts.is_none() {
                // A worker with no admissible proof would only pin text
                // without reverse edges through which to release it.
                if batch.generation != 0 {
                    continue;
                }
                // Eager inputs are still private to the draft. Permit an
                // independent attempt if a later context shortens the proof.
                body.sample.count.store(LOOP, Ordering::Relaxed);
            }
            if let Some(old) = self.index.get(body.id)
                && old.current.is_some()
                && old.code.entry().leaf().is_some()
            {
                Arc::make_mut(self.exports.as_mut().unwrap()).bind(body, &old.code, None);
            }
            if facts.is_some() && entry.leaf().is_some() {
                Arc::make_mut(self.exports.as_mut().unwrap()).bind(
                    body,
                    &installed,
                    Some(self.slots),
                );
            }
            self.index.put(body, installed, facts, omitted)?;
            wrote = true;
        }
        Ok(wrote)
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
        let previous = self.table_bytes();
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

        // Account for shared pages once. Released capacity offsets
        // background growth above the admitted foreground directory.
        let bytes = self.table_bytes();
        if bytes < previous {
            self.worker_growth = self.worker_growth.saturating_sub(previous - bytes);
        } else if installed.batch.live.is_some() {
            self.worker_growth += bytes - previous;
        }
    }
}
