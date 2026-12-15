//! A bounded, per-build generation of selected checked function bodies.
//! This is local compiler storage. It must never be used to import libraries.
//! Only successful compilations submit the new generation to the store.

use super::semantic_cache::Fingerprint;
use blake3::Hasher;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::PackageId,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, Mutex},
};

const MAGIC: &[u8] = b"KBOD\x01";
const MAX_ENTRIES: usize = 4096;
const MAX_GENERATION: usize = 16 * 1024 * 1024;
const MAX_RECORD: usize = 256 * 1024;
const PREFIX: usize = 32 + 4;
const OVERHEAD: usize = MAGIC.len() + 32;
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
    owners: BTreeSet<PackageId>,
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
        let mut previous = Records::new();
        for bytes in generations.into_iter().take(2) {
            if let Some(records) = parse(&domain, bytes, cancel)? {
                for (key, record) in records {
                    cancel.check()?;
                    previous.entry(key).or_insert(record);
                }
            }
        }
        Ok(Self(Arc::new(Session {
            domain,
            owners,
            previous,
            next: Mutex::default(),
        })))
    }

    /// Encode the complete selected results after successful checking.
    /// Missing or unsupported bodies are checked again on demand.
    pub fn encode(&self, cancel: &CancellationToken) -> Result<Vec<u8>, Cancelled> {
        cancel.check()?;
        let records = self.0.next.lock().unwrap().records.clone();
        let mut bytes = MAGIC.to_vec();
        for (key, record) in records {
            cancel.check()?;
            bytes.extend_from_slice(&key);
            bytes.extend_from_slice(&(record.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&record);
        }
        bytes.extend_from_slice(&seal(&self.0.domain, &bytes, cancel)?);
        Ok(bytes)
    }

    /// Count actual checks and validated disk hits independently of linking.
    pub fn stats(&self) -> BodyStats {
        let next = self.0.next.lock().unwrap();
        BodyStats {
            checked: next.checked,
            reused: next.reused,
            retained: next.records.len(),
        }
    }

    pub(crate) fn contains(&self, package: &PackageId) -> bool {
        self.0.owners.contains(package)
    }

    pub(crate) fn checked(&self) {
        self.0.next.lock().unwrap().checked += 1;
    }

    pub(crate) fn candidate(&self, key: &Fingerprint) -> Option<&[u8]> {
        self.0.previous.get(key).map(AsRef::as_ref)
    }

    pub(crate) fn promote(&self, key: Fingerprint) {
        let mut next = self.0.next.lock().unwrap();
        next.reused += 1;
        next.insert(key, self.0.previous[&key].clone());
    }

    pub(crate) fn record(&self, key: Fingerprint, bytes: Vec<u8>) {
        if bytes.len() <= MAX_RECORD {
            self.0.next.lock().unwrap().insert(key, bytes.into());
        }
    }
}

impl Generation {
    fn insert(&mut self, key: Fingerprint, record: Arc<[u8]>) {
        // Deterministic selection even when ready packages finish in different
        // orders. Keep a bounded prefix in stable query-key order.
        if self.ceiling.is_some_and(|limit| key >= limit) || self.records.contains_key(&key) {
            return;
        }
        self.bytes += PREFIX + record.len();
        self.records.insert(key, record);
        while self.bytes + OVERHEAD > MAX_GENERATION || self.records.len() > MAX_ENTRIES {
            let (limit, evicted) = self.records.pop_last().expect("nonempty generation");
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
    let mut hash = Hasher::new_derive_key("kagari checked body session v1");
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
) -> Result<Option<Records>, Cancelled> {
    if !(OVERHEAD..=MAX_GENERATION).contains(&bytes.len()) || !bytes.starts_with(MAGIC) {
        return Ok(None);
    }
    let (encoded, digest) = bytes.split_at(bytes.len() - 32);
    if seal(domain, encoded, cancel)? != digest {
        return Ok(None);
    }
    let mut body = &encoded[MAGIC.len()..];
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
