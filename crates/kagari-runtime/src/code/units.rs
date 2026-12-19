//! A cycle of exact lexical references has one lifetime. Outside a cycle,
//! ownership follows the direction of the reference, so retaining a shared
//! helper never keeps its unrelated callers alive.

#[cfg(test)]
use std::sync::OnceLock;
use std::{fmt, mem, sync::Arc};

use kagari_base::cancellation::CancellationToken;

use super::{BodyIndex, CodeLease, Descriptors, LinkError, PreparedFunc, Storage, poll};

#[derive(Debug)]
pub(super) struct Unit {
    local: Box<[(BodyIndex, PreparedFunc)]>,
    children: Option<Box<Children>>,
    #[cfg(test)]
    on_release: OnceLock<fn()>,
}

#[cfg(all(test, target_pointer_width = "64", target_endian = "little"))]
impl CodeLease {
    /// Exercise a failing finalizer without installing a fake executable entry.
    pub(crate) fn on_unit_release(&self, hook: fn()) {
        let Storage::Unit(unit) = &self.storage else {
            panic!("expected an exact definition");
        };
        unit.on_release.set(hook).unwrap();
    }
}

impl Unit {
    #[inline]
    pub(super) fn members(&self) -> &[(BodyIndex, PreparedFunc)] {
        &self.local
    }

    pub(super) fn children(&self) -> impl Iterator<Item = &Arc<CodeLease>> {
        self.children
            .iter()
            .flat_map(|children| children.rows.iter().map(|(_, child)| child))
    }

    fn position(&self, index: BodyIndex) -> Option<usize> {
        if let [(only, _)] = &*self.local {
            return (*only == index).then_some(0);
        }
        self.local.binary_search_by_key(&index, |row| row.0).ok()
    }

    #[inline]
    pub(super) fn body(&self, index: BodyIndex) -> Option<&PreparedFunc> {
        Some(&self.local[self.position(index)?].1)
    }

    #[cfg(all(test, target_pointer_width = "64", target_endian = "little"))]
    pub(super) fn body_mut(&mut self, index: BodyIndex) -> Option<&mut PreparedFunc> {
        let position = self.position(index)?;
        Some(&mut self.local[position].1)
    }

    pub(super) fn child(&self, index: BodyIndex) -> Option<&Arc<CodeLease>> {
        let rows = &self.children.as_ref()?.rows;
        let position = rows.binary_search_by_key(&index, |row| row.0).ok()?;
        Some(&rows[position].1)
    }
}

struct Children {
    rows: Vec<(BodyIndex, Arc<CodeLease>)>,
    // Empty while live. Reuse the detached rows as the destruction stack.
    next: Option<Box<Children>>,
}

impl fmt::Debug for Children {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.rows.iter().map(|row| row.0))
            .finish()
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        // An independently authored helper chain can be arbitrarily deep.
        // Detach outgoing edges from the last owner's unit before dropping
        // it. Shared children stay alive. This walk needs no allocation.
        let mut pending = self.children.take();
        while let Some(mut current) = pending {
            while let Some((_, child)) = current.rows.pop() {
                if let Some(mut lease) = Arc::into_inner(child)
                    && let Storage::Unit(unit) = &mut lease.storage
                    && let Some(mut outgoing) = unit.children.take()
                {
                    outgoing.next = Some(current);
                    current = outgoing;
                }
            }
            pending = current.next.take();
        }
        #[cfg(test)]
        if let Some(release) = self.on_release.take() {
            release();
        }
    }
}

fn reserve<T>(count: usize) -> Result<Vec<T>, LinkError> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| LinkError::Allocation("exact code units"))?;
    Ok(values)
}

pub(super) fn link(
    bodies: Vec<PreparedFunc>,
    edges: Vec<Vec<BodyIndex>>,
    descriptors: Arc<Descriptors>,
    cancel: &CancellationToken,
) -> Result<Box<[Arc<CodeLease>]>, LinkError> {
    let mut owners = reserve(bodies.len())?;
    let mut have_edges = false;
    for (wire, body) in bodies.into_iter().enumerate() {
        poll(cancel)?;
        have_edges |= !edges[wire].is_empty();
        let index = BodyIndex(u32::try_from(wire).map_err(|_| LinkError::FunctionSlotLimit)?);
        owners.push(Arc::new(CodeLease {
            descriptors: Arc::clone(&descriptors),
            storage: Storage::Unit(Unit {
                local: Box::new([(index, body)]),
                children: None,
                #[cfg(test)]
                on_release: OnceLock::new(),
            }),
        }));
    }
    if have_edges {
        let mut walk = Walk::new(&edges, cancel)?;
        for wire in 0..owners.len() {
            poll(cancel)?;
            if walk.rank[wire] == UNSEEN {
                walk.visit(BodyIndex(wire as u32), &mut owners, cancel)?;
            }
        }
    }
    Ok(owners.into_boxed_slice())
}

const UNSEEN: usize = usize::MAX;
const CLOSED: usize = usize::MAX - 1;
// During close, remember a previously selected target in its existing
// scratch entry. Repeated instructions then cost one retained edge.
const SELECTED: usize = usize::MAX - 2;

struct Frame {
    wire: BodyIndex,
    low: usize,
    cursor: usize,
}

struct Walk<'a> {
    edges: &'a [Vec<BodyIndex>],
    rank: Vec<usize>,
    open: Vec<BodyIndex>,
    stack: Vec<Frame>,
}

impl<'a> Walk<'a> {
    fn new(edges: &'a [Vec<BodyIndex>], cancel: &CancellationToken) -> Result<Self, LinkError> {
        let mut rank = reserve(edges.len())?;
        for row in edges {
            poll(cancel)?;
            rank.push(if row.is_empty() { CLOSED } else { UNSEEN });
        }
        Ok(Self {
            edges,
            rank,
            open: Vec::new(),
            stack: Vec::new(),
        })
    }

    fn push(&mut self, wire: BodyIndex) -> Result<(), LinkError> {
        self.open
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("open code units"))?;
        self.stack
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("code unit traversal"))?;
        let low = self.open.len();
        self.rank[wire.0 as usize] = low;
        self.open.push(wire);
        self.stack.push(Frame {
            wire,
            low,
            cursor: 0,
        });
        Ok(())
    }

    // Iterative Tarjan traversal. Only open ranks can lower an ancestor's
    // bound. Closed targets already have their final shared owner.
    fn visit(
        &mut self,
        start: BodyIndex,
        owners: &mut [Arc<CodeLease>],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        self.push(start)?;
        while let Some(frame) = self.stack.last_mut() {
            poll(cancel)?;
            let wire = frame.wire.0 as usize;
            if let Some(&target) = self.edges[wire].get(frame.cursor) {
                frame.cursor += 1;
                let rank = self.rank[target.0 as usize];
                if rank == UNSEEN {
                    self.push(target)?;
                } else {
                    frame.low = frame.low.min(rank);
                }
                continue;
            }
            let frame = self.stack.pop().expect("active lexical traversal");
            if frame.low == self.rank[wire] {
                self.close(frame.low, owners, cancel)?;
            } else if let Some(parent) = self.stack.last_mut() {
                parent.low = parent.low.min(frame.low);
            }
        }
        Ok(())
    }

    fn close(
        &mut self,
        start: usize,
        owners: &mut [Arc<CodeLease>],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let members = &mut self.open[start..];
        let mut rows = Vec::new();
        for &wire in members.iter() {
            for &target in &self.edges[wire.0 as usize] {
                poll(cancel)?;
                let index = target.0 as usize;
                if self.rank[index] == CLOSED {
                    rows.try_reserve(1)
                        .map_err(|_| LinkError::Allocation("code unit children"))?;
                    rows.push((target, Arc::clone(&owners[index])));
                    self.rank[index] = SELECTED;
                }
            }
        }
        for (target, _) in &rows {
            poll(cancel)?;
            self.rank[target.0 as usize] = CLOSED;
        }
        rows.sort_unstable_by_key(|row| row.0);
        let children = (!rows.is_empty()).then(|| Box::new(Children { rows, next: None }));
        let first = members[0].0 as usize;
        let mut merged = None;
        if members.len() > 1 {
            let mut local = reserve(members.len())?;
            members.sort_unstable();
            for &wire in members.iter() {
                poll(cancel)?;
                let unit = unpublished(&mut owners[wire.0 as usize]);
                local.extend(mem::take(&mut unit.local).into_vec());
            }
            merged = Some(local.into_boxed_slice());
        }
        let unit = unpublished(&mut owners[first]);
        if let Some(local) = merged {
            unit.local = local;
        }
        unit.children = children;
        for wire in self.open.drain(start..) {
            poll(cancel)?;
            let index = wire.0 as usize;
            self.rank[index] = CLOSED;
            if index != first {
                owners[index] = Arc::clone(&owners[first]);
            }
        }
        Ok(())
    }
}

fn unpublished(owner: &mut Arc<CodeLease>) -> &mut Unit {
    // No strong edge can point to an open component until close finishes.
    let lease = Arc::get_mut(owner).expect("exclusive unfinished code unit");
    let Storage::Unit(unit) = &mut lease.storage else {
        unreachable!("only VM units participate in lexical linking");
    };
    unit
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kagari_base::cancellation::CancellationToken;
    use kagari_bytecode::{
        program::contract::BodyRole,
        verify::VerifiedCompactProgram,
        word::{Opcode, Operands, ResultSlot},
    };
    use kagari_types::{scalar::BuiltinType, ty::Ty};

    use crate::code::{
        BodyIndex, StagedProgram,
        tests::{add_body, emit, empty_product},
    };

    #[test]
    fn shared_helper_cycle_releases_callers_and_deep_descendants_independently() {
        let cancel = CancellationToken::default();
        let mut program = empty_product("exact-helpers");
        // Two callers share 2 <-> 3. Only 3 reaches the long tail. Dropping
        // the dispatch root first makes the last exact owner release it all.
        let last = if cfg!(miri) { 12 } else { 4096 };
        for i in 0..=last {
            let wire = add_body(
                &mut program,
                &format!("f{i}"),
                Ty::builtin(BuiltinType::Unit),
            );
            let body = &mut program.functions[wire];
            if i >= 2 {
                body.role = BodyRole::Helper;
            }
            let mut call = |target| {
                emit(
                    body,
                    Opcode::CallHelper,
                    Operands::CallDirect {
                        ref_base: 0,
                        scalar_base: 0,
                        target,
                        result: ResultSlot::Unit,
                    },
                );
            };
            match i {
                0 | 1 => call(2),
                3 => {
                    call(2);
                    call(4);
                    call(4);
                }
                _ if i != last => call(i + 1),
                _ => {}
            }
            emit(body, Opcode::ReturnUnit, Operands::None);
        }
        let product = VerifiedCompactProgram::new(program, &cancel).unwrap();
        let linked = StagedProgram::link(product, &cancel).unwrap();
        let root = &linked.image.code;
        let retained = Arc::clone(root.select(BodyIndex(0)));
        let sibling = Arc::downgrade(root.select(BodyIndex(1)));
        let cycle = Arc::downgrade(retained.select(BodyIndex(2)));
        let mut next = retained.select(BodyIndex(2));
        for index in 4..=last {
            next = next.select(BodyIndex(index));
        }
        let leaf = Arc::downgrade(next);
        drop(linked);
        assert!(sibling.upgrade().is_none());
        let helper = retained.select(BodyIndex(2));
        assert!(helper.body(BodyIndex(3)).is_some());
        assert!(helper.select(BodyIndex(4)).body(BodyIndex(4)).is_some());
        assert!(leaf.upgrade().is_some());
        drop(retained);
        assert!(cycle.upgrade().is_none());
        assert!(leaf.upgrade().is_none());
    }
}
