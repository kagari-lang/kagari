//! Shared Map and Set operations over Runtime-owned lanes.

use kagari_runtime::compact::{GenericCtx, GenericValue, LaneId, NativeFault, Scalar};

use super::index::{
    ChainPosition, HASH, HEAD, KEY, LinkWrite, NEXT, POLL_CHUNK, PREV, Row, VALUE, append_links,
    bucket_for, decode_neighbor, rebuild,
};

const INITIAL_BUCKETS: usize = 8;
const CAPACITY: NativeFault = NativeFault::Failed("hash table capacity overflow");
const HASH_CALLBACK: usize = 0;
const EQ_CALLBACK: usize = 1;

type PreparedLinks<'a, const N: usize> = [Option<(LinkWrite, GenericValue<'a>)>; N];

pub(crate) struct Table<'a> {
    owner: GenericValue<'a>,
    lanes: [LaneId<'a>; VALUE],
    values: Option<LaneId<'a>>,
}

struct Insertion {
    hash: i64,
    row: Row,
    buckets: usize,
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
        let row = Row(index);
        Ok((self.key(cx, row)?, self.value(cx, row)?))
    }

    /// Use the same selected Hash and PartialEq witnesses as a public insertion.
    pub(crate) fn insert<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        key: &GenericValue<'s>,
        value: &GenericValue<'s>,
    ) -> Result<(), NativeFault> {
        self.check_edit(cx)?;
        let (hash, row) = self.probe(cx, key)?;
        self.commit_insert(cx, hash, row, key, Some(value))
    }

    pub(super) fn commit_insert<'s>(
        &self,
        cx: &mut GenericCtx<'s, '_>,
        hash: i64,
        row: Option<Row>,
        key: &GenericValue<'s>,
        value: Option<&GenericValue<'s>>,
    ) -> Result<(), NativeFault> {
        match row {
            Some(row) => self.overwrite(cx, row, value),
            None => self.append(cx, hash, key, value),
        }
    }

    pub(super) fn from_owner(
        cx: &GenericCtx<'a, '_>,
        owner: GenericValue<'a>,
        map: bool,
    ) -> Result<Self, NativeFault> {
        let lanes = [
            cx.lane(&owner, HEAD)?,
            cx.lane(&owner, NEXT)?,
            cx.lane(&owner, PREV)?,
            cx.lane(&owner, HASH)?,
            cx.lane(&owner, KEY)?,
        ];
        let values = map.then(|| cx.lane(&owner, VALUE)).transpose()?;
        Ok(Self {
            owner,
            lanes,
            values,
        })
    }

    pub(super) fn check_edit(&self, cx: &mut GenericCtx<'_, '_>) -> Result<(), NativeFault> {
        // Even a duplicate insertion or a missed removal is a mutator at entry.
        cx.edit::<(), _>(&self.owner, |_| ())
    }

    pub(crate) fn len(&self, cx: &mut GenericCtx<'_, '_>) -> Result<usize, NativeFault> {
        cx.len::<()>(&self.owner, self.lanes[KEY])
    }

    pub(super) fn revision(&self, cx: &mut GenericCtx<'_, '_>) -> Result<u64, NativeFault> {
        cx.revision::<()>(&self.owner)
    }

    pub(super) fn cursor_row(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        index: u64,
        revision: u64,
    ) -> Result<Option<Row>, NativeFault> {
        if revision != self.revision(cx)? {
            return Err(NativeFault::Failed(if self.values.is_some() {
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
        cx.get::<()>(&self.owner, self.lanes[KEY], row.0)
    }

    pub(super) fn value<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        row: Row,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        cx.get::<()>(&self.owner, self.values.expect("map value lane"), row.0)
    }

    pub(super) fn probe(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        key: &GenericValue<'_>,
    ) -> Result<(i64, Option<Row>), NativeFault> {
        cx.with_probe::<(), _>(&self.owner, |probe| {
            let hash_value = probe.invoke_selected(HASH_CALLBACK, &[key])?;
            let hash = probe.read_scalar(&hash_value)?;
            let row = self.find(probe, key, hash)?;
            probe.check_cancel()?;
            Ok((hash, row))
        })
    }

    fn find(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        key: &GenericValue<'_>,
        hash: i64,
    ) -> Result<Option<Row>, NativeFault> {
        let buckets = self.bucket_count(cx)?;
        if buckets == 0 {
            return Ok(None);
        }
        let Some(head) = self.head(cx, bucket_for(hash, buckets))? else {
            return Ok(None);
        };
        let mut row = head;
        let mut visited: usize = 0;
        loop {
            if visited.is_multiple_of(POLL_CHUNK) {
                cx.check_cancel()?;
            }
            if self.scalar_at::<i64>(cx, HASH, row.0)? == hash
                && cx.with_temp_scope(|candidate| {
                    let key = candidate.reborrow(key)?;
                    let stored = self.key(candidate, row)?;
                    let equal = candidate.invoke_selected(EQ_CALLBACK, &[&key, &stored])?;
                    candidate.read_scalar::<bool>(&equal)
                })?
            {
                return Ok(Some(row));
            }
            row = self.neighbor(cx, NEXT, row)?;
            if row == head {
                return Ok(None);
            }
            visited += 1;
        }
    }

    pub(super) fn overwrite(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        row: Row,
        value: Option<&GenericValue<'_>>,
    ) -> Result<(), NativeFault> {
        if let Some(value) = value {
            // Only the value is retained; an equal query key never replaces the stored key.
            cx.set::<()>(
                &self.owner,
                self.values.expect("map value lane"),
                row.0,
                value,
            )?;
        }
        Ok(())
    }

    pub(super) fn append<'row>(
        &self,
        cx: &mut GenericCtx<'row, '_>,
        hash: i64,
        key: &GenericValue<'row>,
        value: Option<&GenericValue<'row>>,
    ) -> Result<(), NativeFault> {
        let entry = Insertion {
            hash,
            row: Row(self.len(cx)?),
            buckets: self.bucket_count(cx)?,
        };
        let hash_value = cx.scalar(hash)?;
        let hash_field = (self.lanes[HASH], &hash_value);
        let key_field = (self.lanes[KEY], key);
        if let Some(value) = value {
            let value_field = (self.values.expect("map value lane"), value);
            self.append_row(cx, entry, [hash_field, key_field, value_field])
        } else {
            self.append_row(cx, entry, [hash_field, key_field])
        }
    }

    fn append_row<const N: usize>(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        entry: Insertion,
        fields: [(LaneId<'_>, &GenericValue<'_>); N],
    ) -> Result<(), NativeFault> {
        let Insertion { hash, row, buckets } = entry;
        if row.0 < row_capacity(buckets) {
            let bucket = bucket_for(hash, buckets);
            let head_and_tail = match self.head(cx, bucket)? {
                Some(head) => Some((head, self.neighbor(cx, PREV, head)?)),
                None => None,
            };
            let links = prepare_links(cx, append_links(bucket, head_and_tail, row))?;
            // Runtime checks row ingress (including Host retention), capacity,
            // and revision before publishing any field. All subsequent writes
            // are to already initialized scalar slots, without polling.
            cx.push_row::<(), N>(&self.owner, fields)?;
            return self.apply_links(cx, links);
        }

        let new_buckets = if buckets == 0 {
            cx.capacity::<()>(&self.owner, self.lanes[HEAD])?
                .max(INITIAL_BUCKETS)
        } else {
            buckets.checked_mul(2).ok_or(CAPACITY)?
        };
        let rows = row_capacity(new_buckets);
        if u32::try_from(rows).is_err() {
            return Err(CAPACITY);
        }
        let rebuilt = [self.lanes[HEAD], self.lanes[NEXT], self.lanes[PREV]];
        let mut targets = [
            (rebuilt[0], new_buckets),
            (rebuilt[1], rows),
            (rebuilt[2], rows),
            (self.lanes[HASH], rows),
            (self.lanes[KEY], rows),
            (self.lanes[KEY], rows),
        ];
        let target_count = if let Some(values) = self.values {
            targets[VALUE] = (values, rows);
            targets.len()
        } else {
            VALUE
        };
        // The staged index includes the incoming row. Runtime admits storage
        // and checks the row before staging, then publishes both without reentry.
        cx.resize_rebuild_u32_and_push_row::<(), N>(
            &self.owner,
            &targets[..target_count],
            &rebuilt,
            fields,
            |staged| rebuild(staged, buckets, new_buckets, hash, row),
        )
    }

    pub(super) fn remove(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        hash: i64,
        row: Row,
    ) -> Result<(), NativeFault> {
        let buckets = self.bucket_count(cx)?;
        let last = Row(self.len(cx)? - 1);
        let removed = self.position(cx, bucket_for(hash, buckets), row)?;
        let unlink = prepare_links(cx, removed.unlink(row))?;
        let relocate = if row != last {
            let last_hash = self.scalar_at::<i64>(cx, HASH, last.0)?;
            let moved = self.position(cx, bucket_for(last_hash, buckets), last)?;
            Some(prepare_links(cx, moved.relocate(last, row, &removed))?)
        } else {
            None
        };
        // All reads, roots and link values are prepared. Revision overflow is
        // checked before unlinking the victim or moving the last dense row.
        cx.mark_structural::<()>(&self.owner)?;
        self.apply_links(cx, unlink)?;
        if let Some(relocate) = relocate {
            for lane in self.dense_lanes() {
                cx.swap::<()>(&self.owner, lane, row.0, last.0)?;
            }
            self.apply_links(cx, relocate)?;
        }
        for lane in self.dense_lanes() {
            cx.truncate::<()>(&self.owner, lane, last.0)?;
        }
        Ok(())
    }

    pub(super) fn clear(&self, cx: &mut GenericCtx<'_, '_>) -> Result<(), NativeFault> {
        cx.mark_structural::<()>(&self.owner)?;
        for lane in self.lanes.into_iter().chain(self.values) {
            cx.clear::<()>(&self.owner, lane)?;
        }
        // No initialized heads or row edges remain. The next append stages a
        // fresh index at the retained capacity rather than scanning on clear.
        Ok(())
    }

    fn dense_lanes(&self) -> impl Iterator<Item = LaneId<'a>> {
        [self.lanes[HASH], self.lanes[KEY]]
            .into_iter()
            .chain(self.values)
    }

    fn bucket_count(&self, cx: &mut GenericCtx<'_, '_>) -> Result<usize, NativeFault> {
        cx.len::<()>(&self.owner, self.lanes[HEAD])
    }

    fn scalar_at<T: Scalar>(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        lane: usize,
        index: usize,
    ) -> Result<T, NativeFault> {
        let value = cx.get::<()>(&self.owner, self.lanes[lane], index)?;
        cx.read_scalar(&value)
    }

    fn head(&self, cx: &mut GenericCtx<'_, '_>, bucket: usize) -> Result<Option<Row>, NativeFault> {
        self.scalar_at(cx, HEAD, bucket).map(Row::decode)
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
        row: Row,
    ) -> Result<ChainPosition, NativeFault> {
        Ok(ChainPosition {
            bucket,
            head: decode_neighbor(self.scalar_at(cx, HEAD, bucket)?)?,
            prev: self.neighbor(cx, PREV, row)?,
            next: self.neighbor(cx, NEXT, row)?,
        })
    }

    fn apply_links<const N: usize>(
        &self,
        cx: &mut GenericCtx<'_, '_>,
        links: PreparedLinks<'_, N>,
    ) -> Result<(), NativeFault> {
        for (write, value) in links.into_iter().flatten() {
            cx.set::<()>(&self.owner, self.lanes[write.lane], write.index, &value)?;
        }
        Ok(())
    }
}

fn prepare_links<'a, const N: usize>(
    cx: &GenericCtx<'a, '_>,
    writes: [Option<LinkWrite>; N],
) -> Result<PreparedLinks<'a, N>, NativeFault> {
    let mut prepared = [const { None }; N];
    for (slot, write) in prepared.iter_mut().zip(writes) {
        if let Some(write) = write {
            *slot = Some((write, cx.scalar(write.encoded())?));
        }
    }
    Ok(prepared)
}

fn row_capacity(buckets: usize) -> usize {
    buckets - buckets / 4
}
