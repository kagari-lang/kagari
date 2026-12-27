//! A bounded, per-build generation of selected checked bodies.
//! This is local compiler storage. It must never be used to import libraries.
//! Only successful compilations submit the new generation to the store.

use super::{ProjectView, semantic_cache::Fingerprint};
use blake3::{Hasher, keyed_hash};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId},
    observe,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, Mutex},
};

const MAGIC: &[u8] = b"KQRY\x01";
const MAX_ENTRIES: usize = 4096;
const MAX_LAYER: usize = 16 * 1024 * 1024;
const MAX_RECORD: usize = 256 * 1024;
const PREFIX: usize = 32 + 4;
const OVERHEAD: usize = MAGIC.len() + 4 + 32;
type Records = BTreeMap<Fingerprint, Arc<[u8]>>;
type Selected = BTreeMap<Fingerprint, (Option<PackageId>, Arc<[u8]>)>;
type BorrowedRecords<'a> = (&'a [u8], Vec<(Fingerprint, &'a [u8])>);

/// Per-snapshot candidates, restricted to the acquired script packages.
/// Retain the handle only until publishing the corresponding generation.
#[derive(Clone)]
pub struct BodySession(Arc<Session>);

impl fmt::Debug for BodySession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BodySession")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

struct Session {
    domain: Fingerprint,
    root: PackageId,
    verdict: Vec<u8>,
    bodies: Layer,
    suppliers: BTreeMap<PackageId, Fingerprint>,
    owners: BTreeSet<PackageId>,
}

#[derive(Default)]
struct Layer {
    previous: Records,
    next: Mutex<Generation>,
}

#[derive(Default)]
struct Generation {
    bytes: usize,
    ceiling: Option<Fingerprint>,
    records: Selected,
    verdict: Vec<u8>,
    checked: usize,
    reused: usize,
}

/// Work for eligible package owners. Counts exclude installed providers.
#[derive(Debug, Clone, Copy)]
pub struct BodyStats {
    /// Bodies entering normal type checking after memo lookup.
    pub checked: usize,
    /// Successfully rebound results from a previous generation.
    pub reused: usize,
    /// Records selected for publication, including promoted hits.
    pub retained: usize,
}

/// Separate frames for the selected root and independently published owners.
#[derive(Default)]
pub struct QueryFrames {
    pub root: Vec<u8>,
    pub suppliers: BTreeMap<PackageId, Vec<u8>>,
}

impl BodySession {
    /// Read the two most recent managed compiler generations, newest first.
    /// The domain must identify this compiler build, providers and options.
    /// Missing or damaged generations contribute no records. Returns an error
    /// on cancellation. The store and local compiler must be trusted.
    pub fn new<'a>(
        domain: Fingerprint,
        root: PackageId,
        owners: BTreeSet<PackageId>,
        generations: impl IntoIterator<Item = &'a [u8]>,
        packages: BTreeMap<PackageId, (Fingerprint, Vec<Vec<u8>>)>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let _stage = observe::span("session.decode");
        let mut bodies = Layer::default();
        let mut verdict = Vec::new();
        bodies.load(&domain, generations, Some(&mut verdict), cancel)?;
        let mut suppliers = BTreeMap::new();
        for (owner, (scope, frames)) in packages {
            cancel.check()?;
            if owners.contains(&owner) {
                bodies.load(&scope, frames.iter().map(Vec::as_slice), None, cancel)?;
                suppliers.insert(owner, scope);
            }
        }
        Ok(Self(Arc::new(Session {
            domain,
            root,
            verdict,
            suppliers,
            bodies,
            owners,
        })))
    }

    /// Complete environment, provider, toolchain and package binding domain.
    pub fn domain(&self) -> Fingerprint {
        self.0.domain
    }

    /// Select the requested package closure for exact source comparison.
    /// Dormant platform modules belong to the sealed provider domain. All
    /// acquired script modules must be represented in the source witness.
    pub fn root_order(
        &self,
        view: &ProjectView,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Option<Vec<ModuleIdentity>> {
        if root != &ModuleIdentity::root(self.0.root.clone()) {
            return None;
        }
        let order = view.module_graph().reachable_order(root, cancel).ok()?;
        if view.modules().count() != order.len() {
            for module in view.modules() {
                cancel.check().ok()?;
                let id = module.identity();
                if self.contains(id.package()) && order.binary_search(id).is_err() {
                    return None;
                }
            }
        }
        Some(order)
    }

    /// Last successful check for this root. Compare the complete current
    /// environment and ordered sources before using its verdict.
    pub fn verdict(&self) -> &[u8] {
        &self.0.verdict
    }

    /// Keep one check witness in the existing root frame. It grants no
    /// executable or checked-HIR authority to a later build.
    pub fn save_verdict(&self, bytes: Vec<u8>) {
        self.0.bodies.next.lock().unwrap().verdict = bytes;
    }

    /// Bytes reserved by the query envelope, excluding its payload.
    pub const FRAME_OVERHEAD: usize = OVERHEAD;

    /// Maximum encoded size of a body-only generation including its envelope.
    /// Whole-selection verdicts have a separate storage budget.
    pub const MAX_LAYER_BYTES: usize = MAX_LAYER;

    /// Borrow the exact proof of an independently bound output record.
    /// This requires the caller to have verified the whole delivery binding.
    pub fn bound_verdict(frame: &[u8]) -> Option<&[u8]> {
        let (len, bytes) = frame.strip_prefix(MAGIC)?.split_first_chunk::<4>()?;
        let (proof, tail) = bytes.split_at_checked(u32::from_le_bytes(*len) as usize)?;
        (tail.len() == 32).then_some(proof)
    }

    /// Encode a complete checked comparison under its own root domain.
    /// No supplier bodies are attached to this frame.
    pub fn verdict_frame(
        mut proof: Vec<u8>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, Cancelled> {
        let Some(domain) = proof.first_chunk::<32>().copied() else {
            return Ok(Vec::new());
        };
        let Ok(size) = u32::try_from(proof.len()) else {
            return Ok(Vec::new());
        };
        if proof.try_reserve_exact(OVERHEAD + 32).is_err() {
            return Ok(Vec::new());
        }
        proof.splice(..0, MAGIC.iter().copied().chain(size.to_le_bytes()));
        finish_frame(&domain, &mut proof, cancel)?;
        Ok(proof)
    }

    /// Encode the complete selected results after successful checking.
    /// Missing or unsupported bodies are checked again on demand.
    pub fn encode(&self, cancel: &CancellationToken) -> Result<QueryFrames, Cancelled> {
        cancel.check()?;
        let _stage = observe::span("session.encode");
        if observe::enabled() {
            let bodies = self.stats();
            observe::count("session.checked", bodies.checked);
            observe::count("session.body_hits", bodies.reused);
            observe::count("session.retained_bodies", bodies.retained);
        }
        let mut frames = QueryFrames::default();
        self.0.bodies.encode(&mut frames, cancel)?;
        if !frames.root.is_empty() {
            finish_frame(&self.0.domain, &mut frames.root, cancel)?;
        }
        for (owner, bytes) in &mut frames.suppliers {
            cancel.check()?;
            finish_frame(&self.0.suppliers[owner], bytes, cancel)?;
        }
        Ok(frames)
    }

    // Never probe a sibling package or the root with a supplier key. The
    // record's own observed answers still need validation in this view.
    pub(crate) fn scoped_key(&self, owner: &PackageId, key: Fingerprint) -> Fingerprint {
        match self.0.suppliers.get(owner) {
            Some(domain) => *keyed_hash(domain, &key).as_bytes(),
            None => key,
        }
    }

    fn partition(&self, owner: &PackageId) -> Option<PackageId> {
        self.0.suppliers.contains_key(owner).then(|| owner.clone())
    }

    /// Count actual checks and validated disk hits independently of linking.
    pub fn stats(&self) -> BodyStats {
        let next = self.0.bodies.next.lock().unwrap();
        BodyStats {
            checked: next.checked,
            reused: next.reused,
            retained: next.records.len(),
        }
    }

    /// Whether the package is a captured script input in this session.
    pub fn contains(&self, package: &PackageId) -> bool {
        self.0.owners.contains(package)
    }

    pub(crate) fn checked(&self) {
        self.0.bodies.next.lock().unwrap().checked += 1;
    }

    pub(crate) fn candidate(&self, key: &Fingerprint) -> Option<&[u8]> {
        self.0.bodies.candidate(key)
    }

    pub(crate) fn promote(&self, owner: &PackageId, key: Fingerprint) {
        self.0.bodies.promote(self.partition(owner), key);
    }

    pub(crate) fn may_record(&self, key: &Fingerprint, functions: usize) -> bool {
        // Sample in the same stable order as final selection, before collecting
        // reads. Allow two candidates per slot because some cannot be encoded.
        // Always probe prior generations first. Exact byte and entry limits
        // still apply regardless of the estimate or worker order.
        const SAMPLE: usize = MAX_ENTRIES * 2;
        if functions > SAMPLE {
            let rank = u64::from_be_bytes(key[..8].try_into().unwrap());
            if u128::from(rank) * functions as u128 >= (SAMPLE as u128) << 64 {
                observe::count("session.skipped_before_capture", 1);
                return false;
            }
        }
        self.0.bodies.may_record(key)
    }

    pub(crate) fn record(&self, owner: &PackageId, key: Fingerprint, bytes: Vec<u8>) {
        self.0.bodies.record(self.partition(owner), key, bytes);
    }
}

impl Layer {
    fn load<'a>(
        &mut self,
        domain: &Fingerprint,
        generations: impl IntoIterator<Item = &'a [u8]>,
        mut verdict: Option<&mut Vec<u8>>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for bytes in generations.into_iter().take(2) {
            let Some((proof, records)) = parse(domain, bytes, cancel)? else {
                continue;
            };
            if let Some(out) = verdict.as_mut()
                && out.is_empty()
                && proof.starts_with(domain)
            {
                out.extend_from_slice(proof);
            }
            // Validate the whole frame before admitting any record. Only
            // materialize the newest payload of overlapping generations.
            for (key, record) in records {
                cancel.check()?;
                self.previous
                    .entry(key)
                    .or_insert_with(|| Arc::from(record));
            }
        }
        Ok(())
    }

    fn encode(
        &self,
        frames: &mut QueryFrames,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let records = self.next.lock().unwrap();
        // A verdict describes this whole selection. It is never a supplier
        // hint and does not compete with the bounded body map.
        let proof = &records.verdict;
        if !proof.is_empty()
            && let Ok(size) = u32::try_from(proof.len())
        {
            frames.root.extend_from_slice(MAGIC);
            frames.root.extend_from_slice(&size.to_le_bytes());
            frames.root.extend_from_slice(proof);
        }
        for (key, (owner, record)) in &records.records {
            let bytes = match owner {
                Some(owner) => frames.suppliers.entry(owner.clone()).or_default(),
                None => &mut frames.root,
            };
            cancel.check()?;
            if observe::enabled() && self.candidate(key) == Some(record.as_ref()) {
                observe::count("session.identical_records", 1);
                observe::count("session.identical_bytes", PREFIX + record.len());
            }
            if bytes.is_empty() {
                bytes.extend_from_slice(MAGIC);
                bytes.extend_from_slice(&0u32.to_le_bytes());
            }
            bytes.extend_from_slice(key);
            bytes.extend_from_slice(&(record.len() as u32).to_le_bytes());
            bytes.extend_from_slice(record);
        }
        Ok(())
    }

    fn candidate(&self, key: &Fingerprint) -> Option<&[u8]> {
        self.previous.get(key).map(AsRef::as_ref)
    }

    fn promote(&self, owner: Option<PackageId>, key: Fingerprint) {
        if let Some(record) = self.previous.get(&key) {
            let mut next = self.next.lock().unwrap();
            next.reused += 1;
            next.insert(owner, key, record.clone());
        }
    }

    fn may_record(&self, key: &Fingerprint) -> bool {
        // The exclusive ceiling can only decrease after an eviction.
        // Record reads outside the lock. Insertion rechecks under the lock.
        if self.next.lock().unwrap().excluded(key) {
            observe::count("session.excluded_before_record", 1);
            return false;
        }
        true
    }

    fn record(&self, owner: Option<PackageId>, key: Fingerprint, bytes: Vec<u8>) {
        if (1..=MAX_RECORD).contains(&bytes.len()) {
            self.next.lock().unwrap().insert(owner, key, bytes.into());
        } else {
            observe::count("session.oversize", 1);
        }
    }
}

impl Generation {
    fn excluded(&self, key: &Fingerprint) -> bool {
        self.ceiling.as_ref().is_some_and(|limit| key >= limit)
    }

    fn insert(&mut self, owner: Option<PackageId>, key: Fingerprint, record: Arc<[u8]>) {
        // Deterministic selection even when ready packages finish in different
        // orders. Keep a bounded prefix in stable query-key order.
        if self.excluded(&key) || self.records.contains_key(&key) {
            observe::count("session.skipped", 1);
            return;
        }
        self.bytes += PREFIX + record.len();
        self.records.insert(key, (owner, record));
        while self.bytes + OVERHEAD > MAX_LAYER || self.records.len() > MAX_ENTRIES {
            let (limit, (_, evicted)) = self.records.pop_last().expect("nonempty generation");
            observe::count("session.evictions", 1);
            self.ceiling = Some(limit);
            self.bytes -= PREFIX + evicted.len();
        }
    }
}

fn finish_frame(
    domain: &Fingerprint,
    bytes: &mut Vec<u8>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    bytes.extend_from_slice(&seal(domain, bytes, cancel)?);
    Ok(())
}

fn seal(
    domain: &Fingerprint,
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<Fingerprint, Cancelled> {
    let mut hash = Hasher::new_derive_key("kagari root verdict and checked body records");
    hash.update(domain);
    for chunk in bytes.chunks(64 * 1024) {
        cancel.check()?;
        hash.update(chunk);
    }
    Ok(*hash.finalize().as_bytes())
}

fn parse<'a>(
    domain: &Fingerprint,
    bytes: &'a [u8],
    cancel: &CancellationToken,
) -> Result<Option<BorrowedRecords<'a>>, Cancelled> {
    if bytes.len() < OVERHEAD || !bytes.starts_with(MAGIC) {
        return Ok(None);
    }
    let (encoded, digest) = bytes.split_at(bytes.len() - 32);
    if seal(domain, encoded, cancel)? != digest {
        return Ok(None);
    }
    let (size, rest) = encoded[MAGIC.len()..].split_first_chunk::<4>().unwrap();
    let Some((proof, mut body)) = rest.split_at_checked(u32::from_le_bytes(*size) as usize) else {
        return Ok(None);
    };
    if body.len() > MAX_LAYER - OVERHEAD {
        return Ok(None);
    }
    let mut records = Vec::new();
    while !body.is_empty() {
        cancel.check()?;
        let Some((key, len, tail)) = body.split_first_chunk::<32>().and_then(|(key, rest)| {
            rest.split_first_chunk::<4>()
                .map(|(len, tail)| (*key, u32::from_le_bytes(*len) as usize, tail))
        }) else {
            return Ok(None);
        };
        if len == 0
            || len > MAX_RECORD
            || len > tail.len()
            || records.len() >= MAX_ENTRIES
            || records.last().is_some_and(|(prev, _)| prev >= &key)
        {
            return Ok(None);
        }
        let (record, rest) = tail.split_at(len);
        records.push((key, record));
        body = rest;
    }
    Ok(Some((proof, records)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(index: usize) -> Fingerprint {
        let mut key = [0; 32];
        key[..8].copy_from_slice(&(index as u64).to_be_bytes());
        key
    }

    #[test]
    fn root_evidence_is_independent_of_the_body_budget() {
        let cancel = CancellationToken::default();
        let layer = Layer::default();
        let id = key(1);
        layer.record(None, id, vec![7]);
        layer.next.lock().unwrap().verdict = vec![5; MAX_LAYER];
        let mut frames = QueryFrames::default();
        layer.encode(&mut frames, &cancel).unwrap();
        finish_frame(&id, &mut frames.root, &cancel).unwrap();
        let (verdict, records) = parse(&id, &frames.root, &cancel).unwrap().unwrap();
        assert_eq!(records, [(id, &[7][..])]);
        assert_eq!(verdict.len(), MAX_LAYER);
        assert!(parse(&key(2), &frames.root, &cancel).unwrap().is_none());
    }

    #[test]
    fn early_exclusion_preserves_prior_reads_and_order_independent_selection() {
        let count = MAX_ENTRIES + 3;
        let run = |reverse: bool| {
            let mut layer = Layer::default();
            let old = key(count);
            layer.previous.insert(old, Arc::from([9]));
            let mut encoded = 0;
            for i in 0..count {
                let key = key(if reverse { count - 1 - i } else { i });
                if layer.may_record(&key) {
                    encoded += 1;
                    layer.record(None, key, vec![7]);
                }
            }
            assert!(!layer.may_record(&old));
            assert_eq!(layer.candidate(&old), Some([9].as_slice()));
            layer.promote(None, old);
            let selected = layer.next.into_inner().unwrap();
            assert_eq!(selected.reused, 1);
            assert_eq!(selected.records.len(), MAX_ENTRIES);
            assert_eq!(
                selected.records.last_key_value().unwrap().0,
                &key(MAX_ENTRIES - 1)
            );
            (selected.records, encoded)
        };
        let (forward, early) = run(false);
        let (backward, late) = run(true);
        assert_eq!(forward, backward);
        assert_eq!(early, MAX_ENTRIES + 1);
        assert_eq!(late, count);
    }
}
