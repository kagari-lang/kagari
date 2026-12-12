//! Shared Map and Set operations over Runtime-owned lanes.

use std::ops::ControlFlow;

use kagari_runtime::compact::{
    BoundStorage, GenericCtx, GenericValue, LaneScan, NativeFault, Scalar,
};

use super::index::{
    ChainPosition, HASH, HEAD, KEY, LinkWrite, NEXT, POLL_CHUNK, PREV, Row, VALUE, append_links,
    bucket_for, decode_neighbor, rebuild,
};

const INITIAL_BUCKETS: usize = 8;
const CAPACITY: NativeFault = NativeFault::Failed("hash table capacity overflow");
const HASH_CALLBACK: usize = 0;
const EQ_CALLBACK: usize = 1;

pub(crate) struct Table<'a> {
    owner: BoundStorage<'a, ()>,
    map: bool,
}

// Consumed before any further callback or structural edit on the table.
pub(super) enum Probe {
    Hit(Hit),
    Vacant(Vacancy),
}

pub(super) struct Hit {
    pub(super) row: Row,
    buckets: usize,
    bucket: usize,
    head: Row,
}

pub(super) struct Vacancy {
    hash: i64,
    row: Row,
    target: AppendTarget,
}

enum AppendTarget {
    Existing {
        bucket: usize,
        chain: Option<(Row, Row)>,
    },
    Rebuild {
        buckets: usize,
        capacity: usize,
    },
}

impl Probe {
    pub(super) fn hit(self) -> Option<Hit> {
        match self {
            Self::Hit(hit) => Some(hit),
            Self::Vacant(_) => None,
        }
    }
}

impl<'a> Table<'a> {
    pub(super) fn new(cx: &mut GenericCtx<'a, '_>, map: bool) -> Result<Self, NativeFault> {
        let owner = cx.arg(0)?;
        Self::from_owner(cx, owner, map)
    }

    /// Bind an existing map once for a traversal or a sequence of insertions.
    pub(crate) fn map(
        cx: &GenericCtx<'a, '_>,
        owner: GenericValue<'a>,
    ) -> Result<Self, NativeFault> {
        Self::from_owner(cx, owner, true)
    }

    /// Return both fields without probing. The caller must visit dense rows
    /// without allowing a structural edit between visits.
    pub(crate) fn entry<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        index: usize,
    ) -> Result<(GenericValue<'s>, GenericValue<'s>), NativeFault> {
        let [key, value] = cx.read_pair(&self.owner, [(KEY, index), (VALUE, index)])?;
        Ok((key, value))
    }

    pub(super) fn fields<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        row: Row,
    ) -> Result<(GenericValue<'s>, Option<GenericValue<'s>>), NativeFault> {
        if self.map {
            let (key, value) = self.entry(cx, row.0)?;
            Ok((key, Some(value)))
        } else {
            Ok((self.key(cx, row)?, None))
        }
    }

    /// Use the same selected Hash and PartialEq witnesses as a public insertion.
    pub(crate) fn insert<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        key: &GenericValue<'s>,
        value: &GenericValue<'s>,
    ) -> Result<(), NativeFault> {
        self.check_edit(cx)?;
        let probe = self.probe(cx, key)?;
        self.commit_insert(cx, probe, key, Some(value))
    }

    pub(super) fn commit_insert<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        probe: Probe,
        key: &GenericValue<'s>,
        value: Option<&GenericValue<'s>>,
    ) -> Result<(), NativeFault> {
        match probe {
            Probe::Hit(hit) => {
                if let Some(value) = value {
                    // The original equal key remains stored.
                    cx.set(&self.owner, VALUE, hit.row.0, value)?;
                }
                Ok(())
            }
            Probe::Vacant(entry) => {
                let hash = cx.scalar(entry.hash)?;
                if let Some(value) = value {
                    self.append_row(cx, entry, [(HASH, &hash), (KEY, key), (VALUE, value)])
                } else {
                    self.append_row(cx, entry, [(HASH, &hash), (KEY, key)])
                }
            }
        }
    }

    pub(super) fn from_owner(
        cx: &GenericCtx<'a, '_>,
        owner: GenericValue<'a>,
        map: bool,
    ) -> Result<Self, NativeFault> {
        let owner = cx.bind_storage(&owner, if map { VALUE + 1 } else { KEY + 1 })?;
        Ok(Self { owner, map })
    }

    pub(super) fn receiver(&self) -> GenericValue<'a> {
        self.owner.value()
    }

    pub(super) fn check_edit(&self, cx: &mut GenericCtx<'_, '_>) -> Result<(), NativeFault> {
        // Even a duplicate insertion or a missed removal is a mutator at entry.
        cx.edit(&self.owner, |_| ())
    }

    pub(crate) fn len(&self, cx: &mut GenericCtx<'_, '_>) -> Result<usize, NativeFault> {
        cx.len(&self.owner, KEY)
    }

    pub(super) fn revision(&self, cx: &mut GenericCtx<'_, '_>) -> Result<u64, NativeFault> {
        cx.revision(&self.owner)
    }

    pub(super) fn cursor_row(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        index: u64,
        revision: u64,
    ) -> Result<Option<Row>, NativeFault> {
        if revision != self.revision(cx)? {
            return Err(NativeFault::Failed(if self.map {
                "HashMap iterator invalidated by structural mutation"
            } else {
                "HashSet iterator invalidated by structural mutation"
            }));
        }
        let len = self.len(cx)?;
        Ok((index < len as u64).then_some(Row(index as usize)))
    }

    pub(super) fn key<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        row: Row,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        cx.get(&self.owner, KEY, row.0)
    }

    pub(super) fn value<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        row: Row,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        cx.get(&self.owner, VALUE, row.0)
    }

    pub(super) fn probe(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        key: &GenericValue<'_>,
    ) -> Result<Probe, NativeFault> {
        cx.with_probe(&self.owner, |probe| {
            let hash_value = probe.invoke_selected(HASH_CALLBACK, &[key])?;
            let hash = probe.read_scalar(&hash_value)?;
            let mut visited = 0;
            // The probe already owns a temporary root suffix. Its first candidate
            // stays live there until the guard drops. Only a full-hash collision
            // needs another attempt, with a fresh suffix to bound reference roots.
            let mut step = self.find(probe, key, hash, None, &mut visited)?;
            let result = loop {
                match step {
                    ControlFlow::Break(result) => break result,
                    ControlFlow::Continue(rejected) => {
                        step = probe.with_temp_scope(|candidate| {
                            self.find(candidate, key, hash, Some(rejected), &mut visited)
                        })?;
                    }
                }
            };
            probe.check_cancel()?;
            Ok(result)
        })
    }

    fn find(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        key: &GenericValue<'_>,
        hash: i64,
        after: Option<Hit>,
        visited: &mut usize,
    ) -> Result<ControlFlow<Probe, Hit>, NativeFault> {
        let selection =
            cx.scan_prefix(&self.owner, KEY, |lanes| scan(lanes, hash, after, visited))?;
        let (stored, hit) = match selection {
            ControlFlow::Break(entry) => return Ok(ControlFlow::Break(Probe::Vacant(entry))),
            ControlFlow::Continue(pair) => pair,
        };
        // The read loan ends before equality. An unequal key resumes at its outgoing link.
        let key = cx.reborrow(key)?;
        let equal = cx.invoke_selected(EQ_CALLBACK, &[&key, &stored])?;
        Ok(if cx.read_scalar::<bool>(&equal)? {
            ControlFlow::Break(Probe::Hit(hit))
        } else {
            ControlFlow::Continue(hit)
        })
    }

    fn append_row<const N: usize>(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        entry: Vacancy,
        fields: [(usize, &GenericValue<'_>); N],
    ) -> Result<(), NativeFault> {
        let Vacancy { hash, row, target } = entry;
        let (buckets, capacity) = match target {
            AppendTarget::Existing { bucket, chain } => {
                let links = encode_links(append_links(bucket, chain, row));
                return cx.push_indexed_row(&self.owner, fields, &links);
            }
            AppendTarget::Rebuild { buckets, capacity } => (buckets, capacity),
        };
        let new_buckets = if buckets == 0 {
            capacity.max(INITIAL_BUCKETS)
        } else {
            buckets.checked_mul(2).ok_or(CAPACITY)?
        };
        let rows = row_capacity(new_buckets);
        if u32::try_from(rows).is_err() {
            return Err(CAPACITY);
        }
        let rebuilt = [HEAD, NEXT, PREV];
        let targets = [
            (HEAD, new_buckets),
            (NEXT, rows),
            (PREV, rows),
            (HASH, rows),
            (KEY, rows),
            (VALUE, rows),
        ];
        let target_count = if self.map { targets.len() } else { VALUE };
        // The staged index includes the incoming row. Runtime admits storage
        // and checks the row before staging, then publishes both without reentry.
        cx.resize_rebuild_u32_and_push_row(
            &self.owner,
            &targets[..target_count],
            &rebuilt,
            fields,
            |staged| rebuild(staged, buckets, new_buckets, hash, row),
        )
    }

    pub(super) fn remove(&self, cx: &mut GenericCtx<'_, '_>, hit: Hit) -> Result<(), NativeFault> {
        let Hit {
            row,
            buckets,
            bucket,
            head,
        } = hit;
        let last = Row(self.len(cx)? - 1);
        let removed = self.position(cx, bucket, head, row)?;
        let mut edits = [None; 8];
        edits[..3].copy_from_slice(&removed.unlink(row));
        if row != last {
            let last_hash = self.scalar_at::<i64>(cx, HASH, last.0)?;
            let source = bucket_for(last_hash, buckets);
            let source_head = if source == bucket {
                head
            } else {
                decode_neighbor(self.scalar_at(cx, HEAD, source)?)?
            };
            let moved = self.position(cx, source, source_head, last)?;
            edits[3..].copy_from_slice(&moved.relocate(last, row, &removed));
        }
        let updates = encode_links(edits);
        if self.map {
            cx.swap_remove_indexed_row(&self.owner, &[HASH, KEY, VALUE], row.0, &updates)
        } else {
            cx.swap_remove_indexed_row(&self.owner, &[HASH, KEY], row.0, &updates)
        }
    }

    pub(super) fn clear(&self, cx: &mut GenericCtx<'_, '_>) -> Result<(), NativeFault> {
        // A subsequent append rebuilds the index at retained capacity.
        cx.clear_rows(&self.owner)
    }

    fn scalar_at<T: Scalar>(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        lane: usize,
        index: usize,
    ) -> Result<T, NativeFault> {
        let value = cx.get(&self.owner, lane, index)?;
        cx.read_scalar(&value)
    }

    fn neighbor(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        lane: usize,
        row: Row,
    ) -> Result<Row, NativeFault> {
        decode_neighbor(self.scalar_at(cx, lane, row.0)?)
    }

    fn position(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        bucket: usize,
        head: Row,
        row: Row,
    ) -> Result<ChainPosition, NativeFault> {
        Ok(ChainPosition {
            bucket,
            head,
            prev: self.neighbor(cx, PREV, row)?,
            next: self.neighbor(cx, NEXT, row)?,
        })
    }
}

fn scan(
    lanes: &LaneScan<'_>,
    hash: i64,
    after: Option<Hit>,
    visited: &mut usize,
) -> Result<ControlFlow<Vacancy, (usize, Hit)>, NativeFault> {
    let (buckets, bucket, head, mut previous) = match after {
        Some(hit) => (hit.buckets, hit.bucket, Some(hit.head), Some(hit.row)),
        None => {
            let buckets = lanes.len(HEAD)?;
            if buckets == 0 {
                (0, 0, None, None)
            } else {
                let bucket = bucket_for(hash, buckets);
                let head = Row::decode(lanes.scalar(HEAD, bucket)?);
                (buckets, bucket, head, None)
            }
        }
    };
    if let Some(head) = head {
        loop {
            let row = if let Some(last) = previous {
                let next = decode_neighbor(lanes.scalar(NEXT, last.0)?)?;
                if next == head {
                    break;
                }
                next
            } else {
                head
            };
            if visited.is_multiple_of(POLL_CHUNK) {
                lanes.check_cancel()?;
            }
            *visited += 1;
            if lanes.scalar::<i64>(HASH, row.0)? == hash {
                let hit = Hit {
                    row,
                    buckets,
                    bucket,
                    head,
                };
                return Ok(ControlFlow::Continue((row.0, hit)));
            }
            previous = Some(row);
        }
    }

    let row = Row(lanes.len(KEY)?);
    let target = if row.0 < row_capacity(buckets) {
        AppendTarget::Existing {
            bucket,
            chain: head.zip(previous),
        }
    } else {
        AppendTarget::Rebuild {
            buckets,
            capacity: lanes.capacity(HEAD)?,
        }
    };
    Ok(ControlFlow::Break(Vacancy { hash, row, target }))
}

fn encode_links<const N: usize>(
    writes: [Option<LinkWrite>; N],
) -> [Option<(usize, usize, u32)>; N] {
    writes.map(|link| link.map(|w| (w.lane, w.index, w.encoded())))
}

fn row_capacity(buckets: usize) -> usize {
    buckets - buckets / 4
}
