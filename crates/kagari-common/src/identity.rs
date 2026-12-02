//! Source/semantic identity is distinct from runtime slots and display spelling.
mod codec;
pub mod map;
pub mod mapping;
pub mod metadata;
mod package;
pub mod scoped;
pub mod table;
use crate::{decode_limits::bounded_vec, identifier::is_identifier};
use serde::{Deserialize, Deserializer, Serialize};
use smallvec::SmallVec;
use std::{
    cmp::Ordering,
    fmt::{self, Write},
    hash::{BuildHasher, Hash, Hasher, RandomState},
    iter::FusedIterator,
    sync::{Arc, OnceLock},
};
use thiserror::Error;

pub const MAX_IDENTITY_PATH_SEGMENTS: usize = 64;

/// Maximum combined UTF-8 length of path segments, excluding the package and separators.
pub const MAX_IDENTITY_PATH_BYTES: usize = u16::MAX as usize;

fn definition_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<DefinitionPathSegment>, D::Error> {
    bounded_vec(
        deserializer,
        MAX_IDENTITY_PATH_SEGMENTS,
        "definition identity path segment",
    )
}

/// Opaque, shared package name. Its spelling need not be a Kagari identifier.
#[derive(Clone, Eq)]
pub struct PackageId(Arc<str>);

/// A direct source name selected by the importing package, not a module requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageDependency {
    pub name: String,
    pub target: PackageId,
}

/// Portable package and lexical module path, independent of table or runtime slots.
#[derive(Clone)]
pub struct ModuleIdentity(Arc<ModuleIdentityData>);

struct ModuleIdentityData {
    // Process-local fast rejection only; neither wire data nor an ordering key.
    hash: u64,
    package: PackageId,
    path_text: Box<str>,
    segment_ends: SmallVec<[u16; 4]>,
}

#[derive(Default)]
struct PackedPath {
    text: String,
    ends: SmallVec<[u16; 4]>,
}

impl PackedPath {
    fn push(&mut self, segment: &str) -> Result<(), ModuleIdentityError> {
        if segment.len() > MAX_IDENTITY_PATH_BYTES - self.text.len() {
            return Err(ModuleIdentityError::PathByteLimit);
        }
        self.text.push_str(segment);
        self.ends.push(self.text.len() as u16);
        Ok(())
    }

    fn extend<S: AsRef<str>>(
        &mut self,
        path: impl IntoIterator<Item = S>,
    ) -> Result<(), ModuleIdentityError> {
        for segment in path {
            self.push(segment.as_ref())?;
        }
        Ok(())
    }

    fn finish(self, package: PackageId) -> ModuleIdentity {
        ModuleIdentity::from_parts(package, self.text.into_boxed_str(), self.ends)
    }
}

/// Borrowed, double-ended, exact-size iterator over a module's path segments.
#[derive(Clone, Debug)]
pub struct ModuleSegments<'a> {
    text: &'a str,
    ends: &'a [u16],
    front: usize,
    back: usize,
}

fn byte_offset(ends: &[u16], prefix_len: usize) -> usize {
    if prefix_len == 0 {
        0
    } else {
        usize::from(ends[prefix_len - 1])
    }
}

impl<'a> ModuleSegments<'a> {
    fn get(&self, index: usize) -> Option<&'a str> {
        let end = usize::from(*self.ends.get(index)?);
        Some(&self.text[byte_offset(self.ends, index)..end])
    }
}

impl<'a> Iterator for ModuleSegments<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.front == self.back {
            return None;
        }
        let index = self.front;
        self.front += 1;
        self.get(index)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.back - self.front;
        (remaining, Some(remaining))
    }
}

impl DoubleEndedIterator for ModuleSegments<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.front == self.back {
            return None;
        }
        self.back -= 1;
        self.get(self.back)
    }
}

impl ExactSizeIterator for ModuleSegments<'_> {}

impl FusedIterator for ModuleSegments<'_> {}

struct SegmentList<'a>(ModuleSegments<'a>);

impl fmt::Debug for SegmentList<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.clone()).finish()
    }
}

/// Why a logical module cannot be represented or bound to source.
#[derive(Debug, PartialEq, Eq, Error)]
pub enum ModuleIdentityError {
    #[error("module identity path segment limit exceeded")]
    PathLimit,
    #[error("module identity path byte length limit exceeded")]
    PathByteLimit,
    #[error("module identity requires a nonempty package ID")]
    EmptyPackage,
    #[error("invalid module path segment `{0}`: expected a Kagari identifier")]
    InvalidSegment(String),
}

impl ModuleIdentity {
    fn from_parts(
        package: PackageId,
        path_text: Box<str>,
        segment_ends: SmallVec<[u16; 4]>,
    ) -> Self {
        static STATE: OnceLock<RandomState> = OnceLock::new();
        let hash = STATE.get_or_init(RandomState::new).hash_one((
            package.as_str(),
            segment_ends.as_slice(),
            path_text.as_ref(),
        ));
        Self(Arc::new(ModuleIdentityData {
            hash,
            package,
            path_text,
            segment_ends,
        }))
    }

    /// Construct a path without checking source syntax or segment count.
    /// Returns `PathByteLimit` if its combined text exceeds `MAX_IDENTITY_PATH_BYTES`.
    pub fn new<S: AsRef<str>>(
        package: impl Into<PackageId>,
        path: impl IntoIterator<Item = S>,
    ) -> Result<Self, ModuleIdentityError> {
        let mut packed = PackedPath::default();
        packed.extend(path)?;
        Ok(packed.finish(package.into()))
    }

    /// Construct a package root (no path segments).
    pub fn root(package: impl Into<PackageId>) -> Self {
        PackedPath::default().finish(package.into())
    }

    pub fn package(&self) -> &PackageId {
        &self.0.package
    }

    pub fn path_len(&self) -> usize {
        self.0.segment_ends.len()
    }

    pub fn is_root(&self) -> bool {
        self.0.segment_ends.is_empty()
    }

    pub fn segments(&self) -> ModuleSegments<'_> {
        ModuleSegments {
            text: &self.0.path_text,
            ends: &self.0.segment_ends,
            front: 0,
            back: self.path_len(),
        }
    }

    pub fn segment(&self, index: usize) -> Option<&str> {
        self.segments().get(index)
    }

    pub fn last_segment(&self) -> Option<&str> {
        self.segments().next_back()
    }

    pub fn path_eq<S: AsRef<str>>(&self, expected: &[S]) -> bool {
        self.path_len() == expected.len() && self.segments().eq(expected.iter().map(AsRef::as_ref))
    }

    /// Append one segment, or return `PathByteLimit` if it would not fit.
    pub fn child(&self, segment: &str) -> Result<Self, ModuleIdentityError> {
        self.join([segment])
    }

    /// Append segments in the same package, subject to the combined path byte limit.
    pub fn join<S: AsRef<str>>(
        &self,
        segments: impl IntoIterator<Item = S>,
    ) -> Result<Self, ModuleIdentityError> {
        let mut segments = segments.into_iter();
        let Some(first) = segments.next() else {
            return Ok(self.clone());
        };
        let mut path = PackedPath {
            text: self.0.path_text.to_string(),
            ends: self.0.segment_ends.clone(),
        };
        path.push(first.as_ref())?;
        path.extend(segments)?;
        Ok(path.finish(self.package().clone()))
    }

    /// Lexical parent, or `None` for a package root.
    pub fn parent(&self) -> Option<Self> {
        self.prefix(self.path_len().checked_sub(1)?)
    }

    /// Keep the first `len` segments; returns `None` if the path is shorter.
    pub fn prefix(&self, len: usize) -> Option<Self> {
        if len == self.path_len() {
            return Some(self.clone());
        }
        let ends = self.0.segment_ends.get(..len)?;
        let text = &self.0.path_text[..byte_offset(ends, len)];
        Some(Self::from_parts(
            self.package().clone(),
            text.into(),
            SmallVec::from_slice(ends),
        ))
    }

    /// Compare lexical prefixes, ignoring packages. Out-of-bounds lengths do not match.
    pub fn path_prefix_starts_with(
        &self,
        self_prefix_len: usize,
        other: &ModuleIdentity,
        other_prefix_len: usize,
    ) -> bool {
        if self_prefix_len > self.path_len()
            || other_prefix_len > other.path_len()
            || other_prefix_len > self_prefix_len
        {
            return false;
        }
        if other_prefix_len == 0 {
            return true;
        }
        if self.0.segment_ends[..other_prefix_len] != other.0.segment_ends[..other_prefix_len] {
            return false;
        }
        let bytes = byte_offset(&other.0.segment_ends, other_prefix_len);
        self.0.path_text.as_bytes()[..bytes] == other.0.path_text.as_bytes()[..bytes]
    }

    /// Test for a lexical path prefix, ignoring packages.
    pub fn path_starts_with(&self, other: &ModuleIdentity) -> bool {
        self.path_prefix_starts_with(self.path_len(), other, other.path_len())
    }

    /// Whether this module is `ancestor` or a descendant in the same package.
    pub fn is_within(&self, ancestor: &ModuleIdentity) -> bool {
        self.package() == ancestor.package() && self.path_starts_with(ancestor)
    }

    /// Check a source binding. Only the module path uses identifier syntax;
    /// the package ID is opaque and the source filename need not match either.
    pub fn validate_source(&self) -> Result<(), ModuleIdentityError> {
        if !self.within_path_limit() {
            return Err(ModuleIdentityError::PathLimit);
        }
        if self.package().is_empty() {
            return Err(ModuleIdentityError::EmptyPackage);
        }
        if let Some(segment) = self.segments().find(|segment| !is_identifier(segment)) {
            return Err(ModuleIdentityError::InvalidSegment(segment.to_owned()));
        }
        Ok(())
    }

    pub fn within_path_limit(&self) -> bool {
        self.path_len() <= MAX_IDENTITY_PATH_SEGMENTS
    }

    /// A standalone source owns an unnamed root and a family derived from its source name.
    /// Hex encoding keeps arbitrary host URIs out of the `::` module-path syntax.
    pub fn single_file(source_name: impl Into<String>) -> Self {
        let source_name = source_name.into();
        let mut package = String::from("source-file:");
        for byte in source_name.bytes() {
            write!(package, "{byte:02x}").expect("writing into a String cannot fail");
        }
        Self::root(package)
    }
}

impl Default for ModuleIdentity {
    fn default() -> Self {
        Self::single_file("<anonymous>")
    }
}

impl fmt::Display for ModuleIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}::", self.package())?;
        for (index, segment) in self.segments().enumerate() {
            if index != 0 {
                f.write_str("::")?;
            }
            f.write_str(segment)?;
        }
        Ok(())
    }
}

impl fmt::Debug for ModuleIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleIdentity")
            .field("package", self.package())
            .field("path", &SegmentList(self.segments()))
            .finish()
    }
}

impl PartialEq for ModuleIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.0.hash == other.0.hash
                && self.0.package == other.0.package
                && self.0.segment_ends == other.0.segment_ends
                && self.0.path_text == other.0.path_text)
    }
}

impl Eq for ModuleIdentity {}

impl Hash for ModuleIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.0.hash);
    }
}

impl Ord for ModuleIdentity {
    fn cmp(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.0, &other.0) {
            return Ordering::Equal;
        }
        self.package()
            .cmp(other.package())
            .then_with(|| self.segments().cmp(other.segments()))
    }
}

impl PartialOrd for ModuleIdentity {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Exact portable declaration identity, independent of any in-memory table index.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DefinitionPath {
    pub module: ModuleIdentity,
    #[serde(deserialize_with = "definition_path")]
    pub path: Vec<DefinitionPathSegment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DefinitionKind {
    Function,
    Const,
    Module,
    Struct,
    Field,
    Enum,
    Trait,
    Impl,
    Method,
    Variant,
    AssociatedType,
    Static,
    TypeAlias,
    // Append new kinds to preserve the existing Serde discriminants.
    NativeType,
    HostType,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DefinitionPathSegment {
    pub kind: DefinitionKind,
    pub name: String,
    /// Source-order occurrence among declarations with the same parent, kind and name.
    /// Usually zero; also distinguishes malformed duplicates and unnamed impl blocks.
    pub occurrence: u32,
}

impl DefinitionPath {
    pub fn within_path_limit(&self) -> bool {
        self.module.within_path_limit() && self.path.len() <= MAX_IDENTITY_PATH_SEGMENTS
    }
}

pub fn associated_type_id(owner: &DefinitionPath, name: &str) -> DefinitionPath {
    let mut id = owner.clone();
    id.path.push(DefinitionPathSegment {
        kind: DefinitionKind::AssociatedType,
        name: name.to_owned(),
        occurrence: 0,
    });
    id
}

pub fn associated_const_id(owner: &DefinitionPath, name: &str) -> DefinitionPath {
    let mut id = owner.clone();
    id.path.push(DefinitionPathSegment {
        kind: DefinitionKind::Const,
        name: name.to_owned(),
        occurrence: 0,
    });
    id
}

#[cfg(test)]
mod tests;
