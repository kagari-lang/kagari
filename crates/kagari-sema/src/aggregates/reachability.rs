//! Graph-bound visibility specifications and pass-scoped reachability rows.

mod storage;
mod topology;

#[cfg(test)]
mod tests;

use self::{
    storage::{Cache, ModuleCursor, ModuleFilter, Row},
    topology::Topology,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use kagari_hir::imports::ModuleGraph;
use std::{
    borrow::Borrow,
    collections::{BTreeSet, HashSet},
    fmt, iter, mem,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

#[cfg(test)]
use std::sync::atomic::AtomicUsize;

const CACHE_BYTE_LIMIT: usize = 1024 * 1024;

/// Identity of one frozen ordinal space, not a hash of the input graph.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct GraphId(u64);

impl GraphId {
    fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("reachability graph identity exhausted"),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(transparent)]
pub(super) struct ModuleIdx(u32);

impl ModuleIdx {
    fn at(index: usize) -> Self {
        let index = u32::try_from(index).expect("module ordinal exceeds u32");
        assert!(index < u32::MAX, "module count exceeds u32");
        Self(index)
    }

    pub(super) fn offset(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
struct SccId(u32);

impl SccId {
    const UNASSIGNED: Self = Self(u32::MAX);

    fn at(index: usize) -> Self {
        Self(ModuleIdx::at(index).0)
    }

    fn offset(self) -> usize {
        self.0 as usize
    }
}

/// Cheap to retain and clone; production specs never own materialized rows.
#[derive(Clone, Debug)]
pub(super) struct VisibilitySpec {
    graph: GraphId,
    selection: Selection,
}

impl PartialEq for VisibilitySpec {
    /// Compares spec identity, not semantic equality of different expressions.
    fn eq(&self, other: &Self) -> bool {
        if self.graph != other.graph {
            return false;
        }
        let (mut left, mut right) = (&self.selection, &other.selection);
        loop {
            match (left, right) {
                (Selection::All, Selection::All) | (Selection::Empty, Selection::Empty) => {
                    return true;
                }
                (Selection::Scc(a), Selection::Scc(b)) => return a == b,
                (Selection::Intersection(a), Selection::Intersection(b)) => {
                    if Arc::ptr_eq(a, b) {
                        return true;
                    }
                    if a.root != b.root {
                        return false;
                    }
                    (left, right) = (&a.parent, &b.parent);
                }
                #[cfg(test)]
                (Selection::Custom(a), Selection::Custom(b)) => return a == b,
                _ => return false,
            }
        }
    }
}

impl Eq for VisibilitySpec {}

#[derive(Clone, Debug)]
enum Selection {
    All,
    Empty,
    Scc(SccId),
    Intersection(Arc<Intersection>),
    #[cfg(test)]
    Custom(Arc<ModuleFilter>),
}

struct Intersection {
    root: SccId,
    parent: Selection,
}

impl fmt::Debug for Intersection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Intersection")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl Drop for Intersection {
    fn drop(&mut self) {
        // A long unshared suffix must not recurse through Arc destructors.
        let mut parent = mem::replace(&mut self.parent, Selection::All);
        while let Selection::Intersection(node) = parent {
            let Some(mut node) = Arc::into_inner(node) else {
                break;
            };
            parent = mem::replace(&mut node.parent, Selection::All);
        }
    }
}

/// Immutable SCC topology with a byte-capped, lazily populated row cache.
pub(super) struct ReachabilityOracle {
    graph: GraphId,
    topology: Topology,
    cache: Mutex<Cache>,
    byte_limit: usize,
    #[cfg(test)]
    materializations: AtomicUsize,
}

impl ReachabilityOracle {
    /// Freezes the graph without materializing any reachability rows.
    pub(super) fn new(graph: &ModuleGraph, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let nodes = graph
            .modules()
            .map(|(module, node)| (module, node.dependencies()));
        Self::from_nodes(nodes, cancel, CACHE_BYTE_LIMIT)
    }

    /// Freezes a synthetic graph with one singleton component per distinct module.
    pub(super) fn standalone<'a>(
        modules: impl IntoIterator<Item = &'a ModuleIdentity>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let mut ordered = BTreeSet::new();
        for module in modules {
            cancel.check()?;
            ordered.insert(module);
        }
        let nodes = ordered.into_iter().map(|module| (module, [].as_slice()));
        Self::from_nodes(nodes, cancel, CACHE_BYTE_LIMIT)
    }

    fn from_nodes<'a>(
        nodes: impl IntoIterator<Item = (&'a ModuleIdentity, &'a [ModuleIdentity])>,
        cancel: &CancellationToken,
        byte_limit: usize,
    ) -> Result<Self, Cancelled> {
        Ok(Self {
            topology: Topology::build(nodes, cancel)?,
            graph: GraphId::fresh(),
            cache: Mutex::default(),
            byte_limit,
            #[cfg(test)]
            materializations: AtomicUsize::default(),
        })
    }

    /// Store this opaque ID with indexes bound to this graph.
    pub(super) fn graph_id(&self) -> GraphId {
        self.graph
    }

    pub(super) fn ordinal(&self, module: &ModuleIdentity) -> Option<ModuleIdx> {
        self.topology.modules.get(module).copied()
    }

    pub(super) fn module_count(&self) -> usize {
        self.topology.identities.len()
    }

    /// Selects all representative graph modules without a row.
    pub(super) fn all(&self) -> VisibilitySpec {
        self.spec(Selection::All)
    }

    /// Selects the root's transitive closure intersected with `parent`.
    /// Unknown roots select nothing. Panics if `parent` belongs to another graph.
    pub(super) fn for_module(
        &self,
        parent: &VisibilitySpec,
        root: &ModuleIdentity,
    ) -> VisibilitySpec {
        self.validate(parent);
        let Some(root) = self.topology.component(root) else {
            return self.spec(Selection::Empty);
        };
        self.spec(match &parent.selection {
            Selection::All => Selection::Scc(root),
            Selection::Empty => Selection::Empty,
            Selection::Scc(id) if *id == root => Selection::Scc(root),
            Selection::Intersection(node) if node.root == root => parent.selection.clone(),
            _ => Selection::Intersection(Arc::new(Intersection {
                root,
                parent: parent.selection.clone(),
            })),
        })
    }

    /// Materializes visibility once for a pass. Panics on a mismatched graph.
    pub(super) fn scope(
        &self,
        spec: &VisibilitySpec,
        cancel: &CancellationToken,
    ) -> Result<ActiveModuleFilter<'_>, Cancelled> {
        self.validate(spec);
        cancel.check()?;
        let row = match &spec.selection {
            Selection::All => None,
            Selection::Empty => Some(Row::Transient(ModuleFilter::Sorted(Box::default()))),
            Selection::Scc(root) => Some(self.row(*root, cancel)?),
            Selection::Intersection(node) => Some(self.intersection(node, cancel)?),
            #[cfg(test)]
            Selection::Custom(row) => Some(Row::Shared(row.clone())),
        };
        cancel.check()?;
        Ok(ActiveModuleFilter { oracle: self, row })
    }

    /// Trims a test view without changing either its parent's spec or any cache row.
    #[cfg(test)]
    pub(super) fn trim_for_test(
        &self,
        parent: &VisibilitySpec,
        mut keep: impl FnMut(&ModuleIdentity) -> bool,
        cancel: &CancellationToken,
    ) -> Result<VisibilitySpec, Cancelled> {
        let parent = self.scope(parent, cancel)?;
        let mut kept = Vec::new();
        for (module, &ordinal) in &self.topology.modules {
            cancel.check()?;
            if parent.contains_ordinal(ordinal) && keep(module) {
                kept.push(ordinal);
            }
        }
        let row =
            ModuleFilter::from_ordinals(self.topology.modules.len(), kept.len(), kept, cancel)?;
        cancel.check()?;
        Ok(self.spec(Selection::Custom(Arc::new(row))))
    }

    fn spec(&self, selection: Selection) -> VisibilitySpec {
        VisibilitySpec {
            graph: self.graph,
            selection,
        }
    }

    fn validate(&self, spec: &VisibilitySpec) {
        assert_eq!(
            self.graph, spec.graph,
            "visibility belongs to another graph"
        );
    }

    fn row(&self, root: SccId, cancel: &CancellationToken) -> Result<Row, Cancelled> {
        let cached = self.cache.lock().expect("reachability cache").get(root);
        if let Some(cached) = cached {
            return Ok(Row::Shared(cached));
        }

        // Cache races can do duplicate work, but no graph walk or row allocation
        // holds the lock, and at most one completed row per SCC is admitted.
        let row = self.build_row(root, cancel)?;
        #[cfg(test)]
        self.materializations.fetch_add(1, Ordering::Relaxed);
        cancel.check()?;
        if !Cache::fits(self.byte_limit, &row) {
            return Ok(Row::Transient(row));
        }
        let row = Arc::new(row);
        let mut cache = self.cache.lock().expect("reachability cache");
        cancel.check()?;
        Ok(Row::Shared(cache.insert(self.byte_limit, root, row)))
    }

    fn build_row(
        &self,
        root: SccId,
        cancel: &CancellationToken,
    ) -> Result<ModuleFilter, Cancelled> {
        let mut reached = vec![root];
        let mut seen = HashSet::from([root]);
        let mut total = 0;
        let mut next = 0;
        while let Some(&component) = reached.get(next) {
            cancel.check()?;
            next += 1;
            total += self.topology.members(component).len();
            for &target in self.topology.dependencies(component) {
                cancel.check()?;
                if seen.insert(target) {
                    reached.push(target);
                }
            }
        }
        let modules = reached
            .into_iter()
            .flat_map(|component| self.topology.members(component).iter().copied());
        ModuleFilter::from_ordinals(self.topology.modules.len(), total, modules, cancel)
    }

    fn intersection(
        &self,
        first: &Intersection,
        cancel: &CancellationToken,
    ) -> Result<Row, Cancelled> {
        let mut row = self.row(first.root, cancel)?;
        let mut seen = HashSet::from([first.root]);
        let mut parent = &first.parent;
        while !row.filter().is_empty() {
            cancel.check()?;
            let (root, next) = match parent {
                Selection::Intersection(node) => (node.root, Some(&node.parent)),
                Selection::Scc(root) => (*root, None),
                #[cfg(test)]
                Selection::Custom(other) => {
                    return Ok(Row::Transient(row.filter().intersect(other, cancel)?));
                }
                Selection::All | Selection::Empty => unreachable!("invalid intersection parent"),
            };
            if seen.insert(root) {
                let other = self.row(root, cancel)?;
                row = Row::Transient(row.filter().intersect(other.filter(), cancel)?);
            }
            let Some(next) = next else { break };
            parent = next;
        }
        Ok(row)
    }

    /// `(charged retained bytes, cached SCC rows, completed SCC row builds)`.
    #[cfg(test)]
    pub(super) fn cache_stats(&self) -> (usize, usize, usize) {
        let (bytes, rows) = self.cache.lock().expect("reachability cache").stats();
        (bytes, rows, self.materializations.load(Ordering::Relaxed))
    }
}

/// One pass's membership row (or unrestricted graph membership), tied to its oracle.
pub(super) struct ActiveModuleFilter<'a> {
    oracle: &'a ReachabilityOracle,
    row: Option<Row>,
}

impl<'a> ActiveModuleFilter<'a> {
    pub(super) fn is_all(&self) -> bool {
        self.row.is_none()
    }

    /// Iterates an explicit selection in canonical identity order.
    pub(super) fn restricted_modules(&self) -> Option<impl Iterator<Item = &'a ModuleIdentity>> {
        let identities = &self.oracle.topology.identities;
        Self::restricted_ordinals(self)
            .map(|ordinals| ordinals.map(move |module| &identities[module.offset()]))
    }

    /// Returns `None` for All. Otherwise the iterator can own or borrow its filter.
    pub(super) fn restricted_ordinals<F: Borrow<Self>>(
        filter: F,
    ) -> Option<impl Iterator<Item = ModuleIdx> + use<'a, F>> {
        if filter.borrow().is_all() {
            return None;
        }
        let mut cursor = ModuleCursor::default();
        Some(iter::from_fn(move || {
            filter
                .borrow()
                .row
                .as_ref()?
                .filter()
                .next_module(&mut cursor)
        }))
    }

    pub(super) fn visible_ordinal(&self, module: &ModuleIdentity) -> Option<ModuleIdx> {
        self.oracle
            .ordinal(module)
            .filter(|&ordinal| self.contains_ordinal(ordinal))
    }

    /// Tests a logical identity using this view's ordinal space only.
    pub(super) fn contains(&self, module: &ModuleIdentity) -> bool {
        self.visible_ordinal(module).is_some()
    }

    pub(super) fn contains_ordinal(&self, module: ModuleIdx) -> bool {
        self.row
            .as_ref()
            .is_none_or(|row| row.filter().contains(module))
    }
}
