//! Bucket chains over dense row positions. Circular links give constant-time
//! tail insertion and let a moved row repair its incoming links directly.

use kagari_runtime::compact::{LaneRebuild, NativeFault};

pub(super) const HEAD: usize = 0;
pub(super) const NEXT: usize = 1;
pub(super) const PREV: usize = 2;
pub(super) const HASH: usize = 3;
pub(super) const KEY: usize = 4;
pub(super) const VALUE: usize = 5;
pub(super) const POLL_CHUNK: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Row(pub(super) usize);

impl Row {
    pub(super) fn decode(link: u32) -> Option<Self> {
        link.checked_sub(1).map(|index| Self(index as usize))
    }
}

#[derive(Clone, Copy)]
pub(super) struct LinkWrite {
    pub(super) lane: usize,
    pub(super) index: usize,
    row: Option<Row>,
}

impl LinkWrite {
    pub(super) fn encoded(self) -> u32 {
        // Row capacities are bounded at allocation; zero is the empty head.
        self.row.map_or(0, |row| (row.0 + 1) as u32)
    }
}

fn point(lane: usize, index: usize, row: Row) -> LinkWrite {
    LinkWrite {
        lane,
        index,
        row: Some(row),
    }
}

pub(super) fn bucket_for(hash: i64, buckets: usize) -> usize {
    let bits = hash as u64;
    ((bits ^ (bits >> 32)) as usize) & (buckets - 1)
}

pub(super) fn append_links(
    bucket: usize,
    head_and_tail: Option<(Row, Row)>,
    row: Row,
) -> [Option<LinkWrite>; 4] {
    match head_and_tail {
        Some((head, tail)) => [
            Some(point(NEXT, row.0, head)),
            Some(point(PREV, row.0, tail)),
            Some(point(NEXT, tail.0, row)),
            Some(point(PREV, head.0, row)),
        ],
        None => [
            Some(point(NEXT, row.0, row)),
            Some(point(PREV, row.0, row)),
            Some(point(HEAD, bucket, row)),
            None,
        ],
    }
}

pub(super) struct ChainPosition {
    pub(super) bucket: usize,
    pub(super) head: Row,
    pub(super) prev: Row,
    pub(super) next: Row,
}

impl ChainPosition {
    pub(super) fn unlink(&self, row: Row) -> [Option<LinkWrite>; 3] {
        if self.next == row {
            return [
                Some(LinkWrite {
                    lane: HEAD,
                    index: self.bucket,
                    row: None,
                }),
                None,
                None,
            ];
        }
        [
            Some(point(NEXT, self.prev.0, self.next)),
            Some(point(PREV, self.next.0, self.prev)),
            (self.head == row).then(|| point(HEAD, self.bucket, self.next)),
        ]
    }

    pub(super) fn relocate(&self, from: Row, to: Row, removed: &Self) -> [Option<LinkWrite>; 5] {
        // Plan from the original links. First account for unlinking `to`,
        // then replace references to `from`, including singleton self-links.
        let redirect = |row, without_victim| {
            let row = if row == to { without_victim } else { row };
            if row == from { to } else { row }
        };
        let prev = redirect(self.prev, removed.prev);
        let next = redirect(self.next, removed.next);
        let head = redirect(self.head, removed.next);
        [
            Some(point(NEXT, to.0, next)),
            Some(point(PREV, to.0, prev)),
            Some(point(NEXT, prev.0, to)),
            Some(point(PREV, next.0, to)),
            Some(point(HEAD, self.bucket, head)),
        ]
    }
}

pub(super) fn rebuild(
    staged: &mut LaneRebuild<'_>,
    old_buckets: usize,
    new_buckets: usize,
    incoming_hash: i64,
    incoming: Row,
) -> Result<(), NativeFault> {
    let mut visited: usize = 0;
    for bucket in 0..old_buckets {
        if bucket.is_multiple_of(POLL_CHUNK) {
            staged.check_cancel()?;
        }
        let Some(head) = Row::decode(staged.old_u32(HEAD, bucket)?) else {
            continue;
        };
        let mut row = head;
        loop {
            if visited.is_multiple_of(POLL_CHUNK) {
                staged.check_cancel()?;
            }
            visited += 1;
            let hash = staged.old_i64(HASH, row.0)?;
            staged_append(staged, bucket_for(hash, new_buckets), row)?;
            row = decode_neighbor(staged.old_u32(NEXT, row.0)?)?;
            if row == head {
                break;
            }
        }
    }
    staged_append(staged, bucket_for(incoming_hash, new_buckets), incoming)
}

fn staged_append(staged: &mut LaneRebuild<'_>, bucket: usize, row: Row) -> Result<(), NativeFault> {
    let head_and_tail = match Row::decode(staged.staged_u32(HEAD, bucket)?) {
        Some(head) => Some((head, decode_neighbor(staged.staged_u32(PREV, head.0)?)?)),
        None => None,
    };
    for write in append_links(bucket, head_and_tail, row)
        .into_iter()
        .flatten()
    {
        staged.set_u32(write.lane, write.index, write.encoded())?;
    }
    Ok(())
}

pub(super) fn decode_neighbor(link: u32) -> Result<Row, NativeFault> {
    Row::decode(link).ok_or(NativeFault::Failed("missing hash table link"))
}
