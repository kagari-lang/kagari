//! A bounded, per-build generation of selected checked bodies and derived queries.
//! This is local compiler storage. It must never be used to import libraries.
//! Only successful compilations submit the new generation to the store.

use super::semantic_cache::Fingerprint;
use blake3::Hasher;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::PackageId,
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
    records: Records,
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

impl BodySession {
    /// Read the two most recent managed compiler generations, newest first.
    /// The domain must identify this compiler build, providers and options.
    /// Missing or damaged generations contribute no records. Returns an error
    /// on cancellation. The store and local compiler must be trusted.
    pub fn new<'a>(
        domain: Fingerprint,
        owners: BTreeSet<PackageId>,
        generations: impl IntoIterator<Item = &'a [u8]>,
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
                        layer.previous.entry(key).or_insert(record);
                    }
                }
            }
        }
        let [bodies, layer] = layers;
        Ok(Self(Arc::new(Session {
            domain,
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
    pub fn encode(&self, cancel: &CancellationToken) -> Result<Vec<u8>, Cancelled> {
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
        let mut bytes = MAGIC.to_vec();
        let pos = bytes.len();
        bytes.extend_from_slice(&[0; 4]);
        self.0.bodies.encode(&mut bytes, cancel)?;
        let size = (bytes.len() - pos - 4) as u32;
        bytes[pos..pos + 4].copy_from_slice(&size.to_le_bytes());
        self.derived().layer.encode(&mut bytes, cancel)?;
        bytes.extend_from_slice(&seal(&self.0.domain, &bytes, cancel)?);
        Ok(bytes)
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

    pub(crate) fn promote(&self, key: Fingerprint) {
        self.0.bodies.promote(key);
    }

    pub(crate) fn record(&self, key: Fingerprint, bytes: Vec<u8>) {
        self.0.bodies.record(key, bytes);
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

    /// Look up a portable lowering record by its concrete input fingerprint.
    pub fn candidate(&self, key: &Fingerprint) -> Option<&[u8]> {
        self.layer.candidate(key)
    }

    /// Count and retain an earlier candidate after successful rebinding.
    pub fn promote(&self, key: Fingerprint) {
        self.layer.promote(key);
    }

    /// Submit a successfully lowered record for bounded retention.
    pub fn record(&self, key: Fingerprint, bytes: Vec<u8>) {
        self.layer.record(key, bytes);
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
    fn encode(&self, bytes: &mut Vec<u8>, cancel: &CancellationToken) -> Result<(), Cancelled> {
        let records = self.next.lock().unwrap();
        for (key, record) in &records.records {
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

    fn promote(&self, key: Fingerprint) {
        if let Some(record) = self.previous.get(&key) {
            let mut next = self.next.lock().unwrap();
            next.reused += 1;
            next.insert(key, record.clone());
        }
    }

    fn record(&self, key: Fingerprint, bytes: Vec<u8>) {
        if (1..=MAX_RECORD).contains(&bytes.len()) {
            self.next.lock().unwrap().insert(key, bytes.into());
        } else {
            observe::count("session.oversize", 1);
        }
    }
}

impl Generation {
    fn insert(&mut self, key: Fingerprint, record: Arc<[u8]>) {
        // Deterministic selection even when ready packages finish in different
        // orders. Keep a bounded prefix in stable query-key order.
        if self.ceiling.is_some_and(|limit| key >= limit) || self.records.contains_key(&key) {
            observe::count("session.skipped", 1);
            return;
        }
        self.bytes += PREFIX + record.len();
        self.records.insert(key, record);
        while self.bytes + OVERHEAD > MAX_LAYER || self.records.len() > MAX_ENTRIES {
            let (limit, evicted) = self.records.pop_last().expect("nonempty generation");
            observe::count("session.evictions", 1);
            self.ceiling = Some(limit);
            self.bytes -= PREFIX + evicted.len();
        }
    }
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

fn parse(
    domain: &Fingerprint,
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<Option<[Records; 2]>, Cancelled> {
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

fn parse_layer(mut body: &[u8], cancel: &CancellationToken) -> Result<Option<Records>, Cancelled> {
    let mut records = Records::new();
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
            || records
                .last_key_value()
                .is_some_and(|(prev, _)| prev >= &key)
        {
            return Ok(None);
        }
        let (record, rest) = tail.split_at(len);
        records.insert(key, Arc::from(record));
        body = rest;
    }
    Ok(Some(records))
}
