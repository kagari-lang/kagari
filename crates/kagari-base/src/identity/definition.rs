//! Exact declaration names, independent of the analysis or executable that owns them.

use crate::identity::{DefinitionKind, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity};
use smallvec::SmallVec;
use std::{
    cmp::Ordering,
    fmt,
    hash::{BuildHasher, Hash, Hasher, RandomState},
    iter,
    sync::{Arc, OnceLock},
};
use thiserror::Error;

/// An immutable declaration name sharing its ancestors and owning module.
///
/// Equality does not require shared allocation. A name by itself does not establish
/// that a declaration exists or is accessible in a particular program.
/// Portable records must resolve it through the file's identity dictionary.
///
/// ```compile_fail
/// use kagari_base::identity::definition::DefinitionId;
/// fn serialize_id(id: DefinitionId) {
///     let _ = postcard::to_allocvec(&id);
/// }
/// ```
#[derive(Clone)]
pub struct DefinitionId(Arc<DefinitionNode>);

enum DefinitionNode {
    Root {
        module: ModuleIdentity,
        hash: u64,
    },
    Child {
        parent: DefinitionId,
        module: ModuleIdentity,
        kind: DefinitionKind,
        name: Arc<str>,
        occurrence: u32,
        depth: u8,
        hash: u64,
    },
}

#[derive(Clone)]
pub(super) struct DefinitionName {
    text: Arc<str>,
    hash: u64,
}

impl DefinitionName {
    pub(super) fn new(name: &str) -> Self {
        Self {
            text: Arc::from(name),
            hash: hash_state().hash_one(name),
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<DefinitionId>() == 8);
    assert!(size_of::<Option<DefinitionId>>() == 8);
};

/// One segment within its parent, including the disambiguator for duplicate names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefinitionSegment<'a> {
    pub kind: DefinitionKind,
    pub name: &'a str,
    pub occurrence: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DefinitionIdError {
    #[error("definition identity path limit exceeded")]
    PathLimit,
}

impl DefinitionId {
    /// Names a module root. Returns `PathLimit` if the module has too many segments.
    pub fn root(module: ModuleIdentity) -> Result<Self, DefinitionIdError> {
        if !module.within_path_limit() {
            return Err(DefinitionIdError::PathLimit);
        }
        let hash = hash_state().hash_one(&module);
        Ok(Self(Arc::new(DefinitionNode::Root { module, hash })))
    }

    /// Names a child of this declaration. Returns `PathLimit` before allocating an
    /// out-of-bounds child.
    pub fn child(
        &self,
        kind: DefinitionKind,
        name: &str,
        occurrence: u32,
    ) -> Result<Self, DefinitionIdError> {
        self.child_with_name(kind, || DefinitionName::new(name), occurrence)
    }

    pub(super) fn child_with_name(
        &self,
        kind: DefinitionKind,
        name: impl FnOnce() -> DefinitionName,
        occurrence: u32,
    ) -> Result<Self, DefinitionIdError> {
        let depth = self.depth() + 1;
        if depth > MAX_IDENTITY_PATH_SEGMENTS {
            return Err(DefinitionIdError::PathLimit);
        }
        let depth = u8::try_from(depth).map_err(|_| DefinitionIdError::PathLimit)?;
        let name = name();
        let hash = hash_state().hash_one((self.cached_hash(), kind, name.hash, occurrence));
        Ok(Self(Arc::new(DefinitionNode::Child {
            parent: self.clone(),
            module: self.module().clone(),
            kind,
            name: name.text,
            occurrence,
            depth,
            hash,
        })))
    }

    /// Builds an exact name from root-to-leaf segments, rejecting oversized paths.
    pub fn from_segments<'a>(
        module: ModuleIdentity,
        segments: impl IntoIterator<Item = DefinitionSegment<'a>>,
    ) -> Result<Self, DefinitionIdError> {
        let mut id = Self::root(module)?;
        for segment in segments {
            id = id.child(segment.kind, segment.name, segment.occurrence)?;
        }
        Ok(id)
    }

    /// Borrows the module containing this declaration.
    pub fn module(&self) -> &ModuleIdentity {
        match &*self.0 {
            DefinitionNode::Root { module, .. } | DefinitionNode::Child { module, .. } => module,
        }
    }

    /// Borrows the immediate declaration parent, not a lexical parent module.
    pub fn parent(&self) -> Option<&Self> {
        match &*self.0 {
            DefinitionNode::Root { .. } => None,
            DefinitionNode::Child { parent, .. } => Some(parent),
        }
    }

    pub fn is_root(&self) -> bool {
        self.parent().is_none()
    }

    pub fn kind(&self) -> Option<DefinitionKind> {
        self.last_segment().map(|segment| segment.kind)
    }

    pub fn name(&self) -> Option<&str> {
        self.last_segment().map(|segment| segment.name)
    }

    pub fn occurrence(&self) -> Option<u32> {
        self.last_segment().map(|segment| segment.occurrence)
    }

    /// The number of declaration segments, excluding the module path.
    pub fn depth(&self) -> usize {
        match &*self.0 {
            DefinitionNode::Root { .. } => 0,
            DefinitionNode::Child { depth, .. } => usize::from(*depth),
        }
    }

    pub fn within_path_limit(&self) -> bool {
        self.depth() <= MAX_IDENTITY_PATH_SEGMENTS && self.module().within_path_limit()
    }

    /// Whether this name equals `member` or is one of its declaration ancestors.
    pub fn contains(&self, member: &Self) -> bool {
        member
            .depth()
            .checked_sub(self.depth())
            .and_then(|distance| member.ancestors().nth(distance))
            .is_some_and(|ancestor| self == ancestor)
    }

    /// Returns the declaration segments in root-to-leaf order.
    pub fn segments(&self) -> SmallVec<[DefinitionSegment<'_>; 4]> {
        let mut segments: SmallVec<_> = self.ancestors().map_while(Self::last_segment).collect();
        segments.reverse();
        segments
    }

    fn ancestors(&self) -> impl Iterator<Item = &Self> {
        iter::successors(Some(self), |id| id.parent())
    }

    fn last_segment(&self) -> Option<DefinitionSegment<'_>> {
        match &*self.0 {
            DefinitionNode::Root { .. } => None,
            DefinitionNode::Child {
                kind,
                name,
                occurrence,
                ..
            } => Some(DefinitionSegment {
                kind: *kind,
                name,
                occurrence: *occurrence,
            }),
        }
    }

    fn cached_hash(&self) -> u64 {
        match &*self.0 {
            DefinitionNode::Root { hash, .. } | DefinitionNode::Child { hash, .. } => *hash,
        }
    }

    // Compare prefixes before their final segment without materializing either path.
    fn compare_segments(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.0, &other.0) {
            return Ordering::Equal;
        }
        match self.depth().cmp(&other.depth()) {
            Ordering::Less => self
                .compare_segments(other.parent().expect("deeper declaration has a parent"))
                .then(Ordering::Less),
            Ordering::Greater => self
                .parent()
                .expect("deeper declaration has a parent")
                .compare_segments(other)
                .then(Ordering::Greater),
            Ordering::Equal => match (&*self.0, &*other.0) {
                (
                    DefinitionNode::Child {
                        parent: left_parent,
                        kind: left_kind,
                        name: left_name,
                        occurrence: left_occurrence,
                        ..
                    },
                    DefinitionNode::Child {
                        parent: right_parent,
                        kind: right_kind,
                        name: right_name,
                        occurrence: right_occurrence,
                        ..
                    },
                ) => left_parent
                    .compare_segments(right_parent)
                    .then_with(|| left_kind.cmp(right_kind))
                    .then_with(|| {
                        if Arc::ptr_eq(left_name, right_name) {
                            Ordering::Equal
                        } else {
                            left_name.cmp(right_name)
                        }
                    })
                    .then_with(|| left_occurrence.cmp(right_occurrence)),
                _ => Ordering::Equal,
            },
        }
    }
}

impl fmt::Debug for DefinitionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DefinitionId")
            .field("module", self.module())
            .field("segments", &self.segments())
            .finish()
    }
}

impl PartialEq for DefinitionId {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.cached_hash() == other.cached_hash()
                && self.depth() == other.depth()
                && self.module() == other.module()
                && self.compare_segments(other).is_eq())
    }
}

impl Eq for DefinitionId {}

impl Hash for DefinitionId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.cached_hash());
    }
}

impl Ord for DefinitionId {
    fn cmp(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.0, &other.0) {
            return Ordering::Equal;
        }
        self.module()
            .cmp(other.module())
            .then_with(|| self.compare_segments(other))
    }
}

impl PartialOrd for DefinitionId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn hash_state() -> &'static RandomState {
    static STATE: OnceLock<RandomState> = OnceLock::new();
    STATE.get_or_init(RandomState::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashMap};

    #[test]
    fn independently_constructed_names_use_value_equality() {
        let module = ModuleIdentity::new("game", ["combat"]).unwrap();
        let player = DefinitionId::root(module.clone())
            .unwrap()
            .child(DefinitionKind::Struct, "Player", 0)
            .unwrap();
        let field = player.child(DefinitionKind::Field, "hp", 0).unwrap();
        let duplicate = player.child(DefinitionKind::Field, "hp", 1).unwrap();
        let other = DefinitionId::from_segments(module, field.segments()).unwrap();

        assert!(!Arc::ptr_eq(&field.0, &other.0));
        assert_eq!(field, other);
        assert_eq!(HashMap::from([(field.clone(), 40)]).get(&other), Some(&40));
        assert_eq!(BTreeMap::from([(field.clone(), 40)]).get(&other), Some(&40));
        assert_eq!(field.kind(), Some(DefinitionKind::Field));
        assert_eq!(field.name(), Some("hp"));
        assert_eq!(field.occurrence(), Some(0));
        assert_eq!(field.parent(), Some(&player));
        assert!(player.contains(&other));
        assert!(other.contains(&field));
        assert!(!duplicate.contains(&other));
        assert!(!field.contains(&player));
    }

    #[test]
    fn ordering_uses_the_first_different_segment_before_depth() {
        let root = DefinitionId::root(ModuleIdentity::root("pkg")).unwrap();
        let a = root.child(DefinitionKind::Struct, "A", 0).unwrap();
        let b = root.child(DefinitionKind::Struct, "B", 0).unwrap();
        let a_member = a.child(DefinitionKind::Field, "z", 0).unwrap();
        let a_duplicate = root.child(DefinitionKind::Struct, "A", 1).unwrap();
        let a_other_kind = root.child(DefinitionKind::Enum, "A", 0).unwrap();

        assert!(root < a);
        assert!(a < a_member);
        assert!(a_member < a_duplicate);
        assert!(a_duplicate < b);
        assert!(b < a_other_kind);
    }

    #[test]
    fn definition_depth_and_module_segment_count_are_checked_separately() {
        let segment = DefinitionSegment {
            kind: DefinitionKind::Struct,
            name: "item",
            occurrence: 0,
        };
        let module = ModuleIdentity::new("pkg", iter::repeat_n("m", 64)).unwrap();
        let id = DefinitionId::from_segments(module.clone(), iter::repeat_n(segment, 64)).unwrap();
        assert_eq!(id.depth(), 64);
        assert_eq!(id.module(), &module);
        assert_eq!(
            id.child(segment.kind, segment.name, 0),
            Err(DefinitionIdError::PathLimit)
        );
        assert_eq!(
            DefinitionId::from_segments(module, iter::repeat_n(segment, 65)),
            Err(DefinitionIdError::PathLimit),
        );
        let oversized = ModuleIdentity::new("pkg", iter::repeat_n("m", 65)).unwrap();
        assert_eq!(
            DefinitionId::root(oversized),
            Err(DefinitionIdError::PathLimit)
        );
    }
}
