use kagari_runtime::compact::{GenericCtx, GenericValue, LaneId, LaneRebuild, NativeFault};

const ROOT: u32 = 0;
const MAX_KEYS: usize = 3;
const CHILD_OFFSET: usize = 1 + 2 * MAX_KEYS;
const WORDS: usize = CHILD_OFFSET + MAX_KEYS + 1;
const INVALID_TREE: NativeFault = NativeFault::Failed("invalid ordered witness tree");
pub(super) const REJECTED_SPLIT: &str = "ordered witness rejected staged split";

#[derive(Clone, Copy, Default)]
struct Entry {
    key: i32,
    slot: u32,
}

#[derive(Default)]
struct Node {
    len: usize,
    // One extra entry and child are available only in the insertion plan.
    entries: [Entry; MAX_KEYS + 1],
    children: [u32; MAX_KEYS + 2],
}

impl Node {
    fn decode(words: [u32; WORDS]) -> Self {
        let mut node = Self {
            len: words[0] as usize,
            ..Self::default()
        };
        let (pairs, _) = words[1..CHILD_OFFSET].as_chunks::<2>();
        for (entry, &[key, slot]) in node.entries.iter_mut().zip(pairs) {
            *entry = Entry {
                key: key as i32,
                slot,
            };
        }
        node.children[..=MAX_KEYS].copy_from_slice(&words[CHILD_OFFSET..]);
        node
    }

    fn encode(&self) -> [u32; WORDS] {
        let mut words = [0; WORDS];
        words[0] = self.len as u32;
        let (pairs, _) = words[1..CHILD_OFFSET].as_chunks_mut::<2>();
        for (pair, entry) in pairs.iter_mut().zip(&self.entries[..self.len]) {
            *pair = [entry.key as u32, entry.slot];
        }
        words[CHILD_OFFSET..][..=self.len].copy_from_slice(&self.children[..=self.len]);
        words
    }

    fn leaf(&self) -> bool {
        self.children[0] == ROOT
    }

    fn search(&self, key: i32) -> Result<usize, usize> {
        self.entries[..self.len].binary_search_by_key(&key, |entry| entry.key)
    }

    fn insert(&mut self, at: usize, entry: Entry, right_child: u32) {
        self.entries.copy_within(at..self.len, at + 1);
        self.children.copy_within(at + 1..=self.len, at + 2);
        self.entries[at] = entry;
        self.children[at + 1] = right_child;
        self.len += 1;
    }

    fn split(&mut self) -> (Entry, Self) {
        const MEDIAN: usize = 1;
        let mut right = Self {
            len: self.len - MEDIAN - 1,
            ..Self::default()
        };
        right.entries[..right.len].copy_from_slice(&self.entries[MEDIAN + 1..self.len]);
        right.children[..=right.len].copy_from_slice(&self.children[MEDIAN + 1..=self.len]);
        self.len = MEDIAN;
        (self.entries[MEDIAN], right)
    }
}

struct Changes {
    nodes: usize,
    writes: Vec<(u32, Node)>,
}

impl Changes {
    fn write(&mut self, id: u32, node: Node) -> Result<(), NativeFault> {
        self.writes
            .try_reserve(1)
            .map_err(|_| NativeFault::Failed("ordered witness edit allocation failed"))?;
        self.writes.push((id, node));
        Ok(())
    }

    fn allocate(&mut self, node: Node) -> Result<u32, NativeFault> {
        let id = u32::try_from(self.nodes).map_err(|_| INVALID_TREE)?;
        self.nodes = self.nodes.checked_add(1).ok_or(INVALID_TREE)?;
        self.write(id, node)?;
        Ok(id)
    }

    fn stage(&self, staged: &mut LaneRebuild<'_>, old_words: usize) -> Result<(), NativeFault> {
        // The public rebuild loan starts zeroed. Only changed nodes are planned;
        // copy the rest from the admitted old lane before applying those changes.
        for offset in 0..old_words {
            if offset % 256 == 0 {
                staged.check_cancel()?;
            }
            staged.set_u32(0, offset, staged.old_u32(0, offset)?)?;
        }
        for (id, node) in &self.writes {
            for (word, value) in node.encode().into_iter().enumerate() {
                staged.set_u32(0, *id as usize * WORDS + word, value)?;
            }
        }
        Ok(())
    }
}

enum Edit {
    Overwrite(u32),
    Inserted,
    Promote(Entry, u32),
}

/// Node zero is always the root and is never used as a child. Each entry stores
/// a stable index into the separate traced value lane; splits move only indices.
pub(super) struct Tree<'a> {
    owner: GenericValue<'a>,
    nodes: LaneId<'a>,
    values: LaneId<'a>,
    words: usize,
    pub(super) len: usize,
}

impl<'a> Tree<'a> {
    pub(super) fn open(cx: &mut GenericCtx<'a, '_>) -> Result<Self, NativeFault> {
        let owner = cx.arg(0)?;
        let nodes = cx.lane(&owner, 0)?;
        let values = cx.lane(&owner, 1)?;
        let words = cx.len::<()>(&owner, nodes)?;
        let len = cx.len::<()>(&owner, values)?;
        Ok(Self {
            owner,
            nodes,
            values,
            words,
            len,
        })
    }

    fn node(&self, cx: &mut GenericCtx<'a, '_>, id: u32) -> Result<Node, NativeFault> {
        cx.check_cancel()?;
        let mut words = [0; WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            let value = cx.get::<()>(&self.owner, self.nodes, id as usize * WORDS + i)?;
            *word = cx.read_scalar(&value)?;
        }
        Ok(Node::decode(words))
    }

    fn value(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        slot: u32,
    ) -> Result<GenericValue<'a>, NativeFault> {
        cx.get::<()>(&self.owner, self.values, slot as usize)
    }

    pub(super) fn get(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        key: i32,
    ) -> Result<Option<GenericValue<'a>>, NativeFault> {
        if self.len == 0 {
            return Ok(None);
        }
        let mut id = ROOT;
        loop {
            let node = self.node(cx, id)?;
            match node.search(key) {
                Ok(at) => return self.value(cx, node.entries[at].slot).map(Some),
                Err(_) if node.leaf() => return Ok(None),
                Err(at) => id = node.children[at],
            }
        }
    }

    pub(super) fn key_at(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        mut rank: usize,
    ) -> Result<Option<i32>, NativeFault> {
        if rank >= self.len {
            return Ok(None);
        }
        Ok(self.in_order(cx, ROOT, &mut rank)?.map(|entry| entry.key))
    }

    fn in_order(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        id: u32,
        rank: &mut usize,
    ) -> Result<Option<Entry>, NativeFault> {
        let node = self.node(cx, id)?;
        for i in 0..=node.len {
            if !node.leaf()
                && let Some(entry) = self.in_order(cx, node.children[i], rank)?
            {
                return Ok(Some(entry));
            }
            if i < node.len {
                if *rank == 0 {
                    return Ok(Some(node.entries[i]));
                }
                *rank -= 1;
            }
        }
        Ok(None)
    }

    pub(super) fn nodes_at_depth(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        depth: u64,
    ) -> Result<u64, NativeFault> {
        if self.len == 0 {
            return Ok(0);
        }
        self.count_nodes(cx, ROOT, depth)
    }

    fn count_nodes(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        id: u32,
        depth: u64,
    ) -> Result<u64, NativeFault> {
        let node = self.node(cx, id)?;
        if depth == 0 {
            return Ok(1);
        }
        let mut count = 0;
        if !node.leaf() {
            for child in &node.children[..=node.len] {
                count += self.count_nodes(cx, *child, depth - 1)?;
            }
        }
        Ok(count)
    }

    pub(super) fn insert(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        key: i32,
        value: &GenericValue<'a>,
        reject_split: bool,
    ) -> Result<(), NativeFault> {
        let old_nodes = self.words / WORDS;
        let mut changes = Changes {
            nodes: old_nodes.max(1),
            writes: Vec::new(),
        };
        let slot = u32::try_from(self.len).map_err(|_| INVALID_TREE)?;
        match self.plan_insert(cx, ROOT, Entry { key, slot }, &mut changes)? {
            Edit::Overwrite(slot) => {
                return cx.set::<()>(&self.owner, self.values, slot as usize, value);
            }
            Edit::Inserted => (),
            Edit::Promote(..) => return Err(INVALID_TREE),
        }
        let words = changes.nodes.checked_mul(WORDS).ok_or(INVALID_TREE)?;
        let value_capacity = self.len.checked_add(1).ok_or(INVALID_TREE)?;
        // This small witness rebuilds the scalar topology for new keys, not on
        // overwrite. The checked operation publishes it together with the value.
        cx.resize_rebuild_u32_and_push_row::<(), 1>(
            &self.owner,
            &[(self.nodes, words), (self.values, value_capacity)],
            &[self.nodes],
            [(self.values, value)],
            |staged| {
                changes.stage(staged, self.words)?;
                if reject_split {
                    if changes.nodes <= old_nodes.max(1) {
                        return Err(NativeFault::Failed("ordered witness did not stage a split"));
                    }
                    return Err(NativeFault::Failed(REJECTED_SPLIT));
                }
                Ok(())
            },
        )
    }

    fn plan_insert(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        id: u32,
        new: Entry,
        changes: &mut Changes,
    ) -> Result<Edit, NativeFault> {
        let mut node = if self.words == 0 {
            Node::default()
        } else {
            self.node(cx, id)?
        };
        match node.search(new.key) {
            Ok(at) => return Ok(Edit::Overwrite(node.entries[at].slot)),
            Err(at) if node.leaf() => node.insert(at, new, ROOT),
            Err(at) => match self.plan_insert(cx, node.children[at], new, changes)? {
                Edit::Promote(entry, right) => node.insert(at, entry, right),
                edit => return Ok(edit),
            },
        }
        if node.len <= MAX_KEYS {
            changes.write(id, node)?;
            return Ok(Edit::Inserted);
        }
        let (separator, right) = node.split();
        let right = changes.allocate(right)?;
        if id != ROOT {
            changes.write(id, node)?;
            return Ok(Edit::Promote(separator, right));
        }
        let left = changes.allocate(node)?;
        let mut root = Node::default();
        root.children[0] = left;
        root.insert(0, separator, right);
        changes.write(ROOT, root)?;
        Ok(Edit::Inserted)
    }

    pub(super) fn take_largest(
        &self,
        cx: &mut GenericCtx<'a, '_>,
    ) -> Result<Option<GenericValue<'a>>, NativeFault> {
        if self.len == 0 {
            return Ok(None);
        }
        let root = self.node(cx, ROOT)?;
        // The reload control only removes from a single leaf. This witness does
        // not implement deletion/rebalancing of split trees.
        if !root.leaf() {
            return Err(NativeFault::Failed(
                "ordered witness take requires a single leaf",
            ));
        }
        let new_len = root.len - 1;
        let removed_slot = root.entries[new_len].slot;
        let result = self.value(cx, removed_slot)?;
        let length = cx.scalar(new_len as u32)?;
        let moved = root.entries[..new_len]
            .iter()
            .position(|entry| entry.slot as usize == new_len);
        let new_slot = cx.scalar(removed_slot)?;
        cx.mark_structural::<()>(&self.owner)?;
        if let Some(moved) = moved {
            cx.swap::<()>(&self.owner, self.values, removed_slot as usize, new_len)?;
            cx.set::<()>(&self.owner, self.nodes, 2 + 2 * moved, &new_slot)?;
        }
        cx.set::<()>(&self.owner, self.nodes, 0, &length)?;
        cx.truncate::<()>(&self.owner, self.values, new_len)?;
        Ok(Some(result))
    }
}
