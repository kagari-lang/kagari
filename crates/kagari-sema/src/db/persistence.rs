//! A bounded, per-build generation of selected checked bodies and derived queries.
//! This is local compiler storage. It must never be used to import libraries.
//! Only successful compilations submit the new generation to the store.

use super::semantic_cache::{Fingerprint, SemanticHash};
use blake3::{Hasher, keyed_hash};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{PackageId, definition::DefinitionId},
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
type BorrowedRecords<'a> = Vec<(Fingerprint, &'a [u8])>;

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
    bodies: Layer,
    suppliers: BTreeMap<PackageId, Fingerprint>,
    derived: DerivedQueries,
}

/// Opaque downstream records under the same toolchain, provider and root
/// domain. The lowering owner supplies keys and validates each candidate
/// against the current admitted inputs before promotion.
pub struct DerivedQueries {
    owners: BTreeSet<PackageId>,
    layer: Layer,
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
        owners: BTreeSet<PackageId>,
        generations: impl IntoIterator<Item = &'a [u8]>,
        packages: BTreeMap<PackageId, (Fingerprint, Vec<Vec<u8>>)>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let _stage = observe::span("session.decode");
        let mut layers = [Layer::default(), Layer::default()];
        for bytes in generations.into_iter().take(2) {
            if let Some(records) = parse(&domain, bytes, cancel)? {
                for (layer, records) in layers.iter_mut().zip(records) {
                    for (key, record) in records {
                        cancel.check()?;
                        // Validate both complete layers before admitting any entry.
                        // Overlapping generations only own the newest payload.
                        layer
                            .previous
                            .entry(key)
                            .or_insert_with(|| Arc::from(record));
                    }
                }
            }
        }
        let [mut bodies, layer] = layers;
        let mut suppliers = BTreeMap::new();
        for (owner, (scope, frames)) in packages {
            cancel.check()?;
            if !owners.contains(&owner) {
                continue;
            }
            for bytes in frames.iter().take(2) {
                if let Some([records, derived]) = parse(&scope, bytes, cancel)?
                    && derived.is_empty()
                {
                    for (key, record) in records {
                        cancel.check()?;
                        bodies
                            .previous
                            .entry(key)
                            .or_insert_with(|| Arc::from(record));
                    }
                }
            }
            suppliers.insert(owner, scope);
        }
        Ok(Self(Arc::new(Session {
            domain,
            suppliers,
            bodies,
            derived: DerivedQueries { owners, layer },
        })))
    }

    /// The compiler may borrow this layer for a single admitted root.
    pub fn derived(&self) -> &DerivedQueries {
        &self.0.derived
    }

    /// Encode the complete selected results after successful checking.
    /// Missing or unsupported bodies are checked again on demand.
    pub fn encode(&self, cancel: &CancellationToken) -> Result<QueryFrames, Cancelled> {
        cancel.check()?;
        let _stage = observe::span("session.encode");
        if observe::enabled() {
            let bodies = self.stats();
            let derived = self.derived().stats();
            observe::count("session.checked", bodies.checked);
            observe::count("session.body_hits", bodies.reused);
            observe::count("session.retained_bodies", bodies.retained);
            observe::count("session.mir_hits", derived.reused);
            observe::count("session.retained_mir", derived.retained);
        }
        let mut frames = QueryFrames {
            root: start_frame(),
            ..Default::default()
        };
        self.0.bodies.encode(&mut frames, cancel)?;
        finish_bodies(&mut frames.root);
        self.derived().layer.encode(&mut frames, cancel)?;
        finish_frame(&self.0.domain, &mut frames.root, cancel)?;
        for (owner, bytes) in &mut frames.suppliers {
            cancel.check()?;
            finish_bodies(bytes);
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

    pub(crate) fn contains(&self, package: &PackageId) -> bool {
        self.derived().contains(package)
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

    pub(crate) fn may_encode(&self, key: &Fingerprint) -> bool {
        self.0.bodies.may_encode(key)
    }

    pub(crate) fn record(&self, owner: &PackageId, key: Fingerprint, bytes: Vec<u8>) {
        self.0.bodies.record(self.partition(owner), key, bytes);
    }
}

/// Successful downstream bindings and the selected output set.
#[derive(Debug, Clone, Copy)]
pub struct DerivedStats {
    pub reused: usize,
    pub retained: usize,
}

impl DerivedQueries {
    /// Only acquired packages may contribute instances.
    pub fn contains(&self, package: &PackageId) -> bool {
        self.owners.contains(package)
    }

    /// Stable owner identity for local lowering keys. Include the whole
    /// parent path, matching the semantic layer without encoding a wire table.
    pub fn declaration_key(id: &DefinitionId) -> Fingerprint {
        let mut hash = SemanticHash::new("kagari query declaration");
        hash.definition(id);
        hash.finish_digest()
    }

    /// Look up a portable lowering record by its concrete input fingerprint.
    pub fn candidate(&self, key: &Fingerprint) -> Option<&[u8]> {
        self.layer.candidate(key)
    }

    /// Count and retain an earlier candidate after successful rebinding.
    pub fn promote(&self, key: Fingerprint) {
        self.layer.promote(None, key);
    }

    /// A false result excludes fresh encoding for this generation. This
    /// is independent of prior lookup. Insertion rechecks concurrent changes.
    pub fn may_encode(&self, key: &Fingerprint) -> bool {
        self.layer.may_encode(key)
    }

    /// Submit a successfully lowered record for bounded retention.
    pub fn record(&self, key: Fingerprint, bytes: Vec<u8>) {
        self.layer.record(None, key, bytes);
    }

    pub fn stats(&self) -> DerivedStats {
        let next = self.layer.next.lock().unwrap();
        DerivedStats {
            reused: next.reused,
            retained: next.records.len(),
        }
    }
}

impl Layer {
    fn encode(
        &self,
        frames: &mut QueryFrames,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let records = self.next.lock().unwrap();
        for (key, (owner, record)) in &records.records {
            let bytes = match owner {
                Some(owner) => frames
                    .suppliers
                    .entry(owner.clone())
                    .or_insert_with(start_frame),
                None => &mut frames.root,
            };
            cancel.check()?;
            if observe::enabled() && self.candidate(key) == Some(record.as_ref()) {
                observe::count("session.identical_records", 1);
                observe::count("session.identical_bytes", PREFIX + record.len());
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

    fn may_encode(&self, key: &Fingerprint) -> bool {
        // The exclusive ceiling can only decrease after an eviction.
        // Release the lock before capturing and encoding checked results.
        if self.next.lock().unwrap().excluded(key) {
            observe::count("session.excluded_before_encode", 1);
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

fn start_frame() -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&[0; 4]);
    bytes
}

fn finish_bodies(bytes: &mut [u8]) {
    let size = (bytes.len() - MAGIC.len() - 4) as u32;
    bytes[MAGIC.len()..][..4].copy_from_slice(&size.to_le_bytes());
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
    let mut hash = Hasher::new_derive_key("kagari checked body session postcard");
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
) -> Result<Option<[BorrowedRecords<'a>; 2]>, Cancelled> {
    if !(OVERHEAD..=2 * MAX_LAYER).contains(&bytes.len()) || !bytes.starts_with(MAGIC) {
        return Ok(None);
    }
    let (encoded, digest) = bytes.split_at(bytes.len() - 32);
    if seal(domain, encoded, cancel)? != digest {
        return Ok(None);
    }
    let Some((size, payload)) = encoded[MAGIC.len()..].split_first_chunk::<4>() else {
        return Ok(None);
    };
    let Some((bodies, derived)) = payload.split_at_checked(u32::from_le_bytes(*size) as usize)
    else {
        return Ok(None);
    };
    if bodies.len().max(derived.len()) + OVERHEAD > MAX_LAYER {
        return Ok(None);
    }
    let Some(first) = parse_layer(bodies, cancel)? else {
        return Ok(None);
    };
    Ok(parse_layer(derived, cancel)?.map(|second| [first, second]))
}

fn parse_layer<'a>(
    mut body: &'a [u8],
    cancel: &CancellationToken,
) -> Result<Option<BorrowedRecords<'a>>, Cancelled> {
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
    Ok(Some(records))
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
    fn early_exclusion_preserves_prior_reads_and_order_independent_selection() {
        let count = MAX_ENTRIES + 3;
        let run = |reverse: bool| {
            let mut layer = Layer::default();
            let old = key(count);
            layer.previous.insert(old, Arc::from([9]));
            let mut encoded = 0;
            for i in 0..count {
                let key = key(if reverse { count - 1 - i } else { i });
                if layer.may_encode(&key) {
                    encoded += 1;
                    layer.record(None, key, vec![7]);
                }
            }
            assert!(!layer.may_encode(&old));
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
