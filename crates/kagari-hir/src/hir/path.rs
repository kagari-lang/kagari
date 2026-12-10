//! Written path names shared by type, value and pattern syntax.

use std::{borrow::Cow, cmp::Ordering, fmt, hash::BuildHasher, mem, num::NonZeroU32};

use rustc_hash::{FxBuildHasher, FxHashMap};
use smallvec::SmallVec;

use crate::hir::stmt::IdRange;

/// Transient names in source order, borrowing written text until interning.
#[derive(Debug, Clone, Default)]
pub(crate) struct Path<'a>(SmallVec<[Cow<'a, str>; 1]>);

impl<'a> Path<'a> {
    pub(crate) fn single(name: impl Into<Cow<'a, str>>) -> Self {
        Self(SmallVec::from_buf([name.into()]))
    }

    pub(crate) fn is_qualified(&self) -> bool {
        self.0.len() > 1
    }

    pub(crate) fn into_single_name(mut self) -> Option<Cow<'a, str>> {
        if self.0.len() == 1 {
            self.0.pop()
        } else {
            None
        }
    }
}

impl<'a> FromIterator<&'a str> for Path<'a> {
    fn from_iter<I: IntoIterator<Item = &'a str>>(segments: I) -> Self {
        Self(segments.into_iter().map(Cow::Borrowed).collect())
    }
}

/// Insertion-order index valid only within the table that minted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Symbol(NonZeroU32);

impl Symbol {
    fn new(index: usize) -> Self {
        let raw = u32::try_from(index)
            .ok()
            .and_then(|index| index.checked_add(1));
        Self(
            raw.and_then(NonZeroU32::new)
                .expect("HIR symbol capacity exhausted"),
        )
    }

    fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }
}

const _: () = assert!(size_of::<Symbol>() == 4);
const _: () = assert!(size_of::<Option<Symbol>>() == 4);

#[derive(Debug, Clone)]
enum SymbolTable {
    Linear(SmallVec<[Box<str>; 1]>),
    Indexed(Box<IndexedSymbols>),
}

#[derive(Debug, Clone)]
struct IndexedSymbols {
    names: Vec<Box<str>>,
    candidates: FxHashMap<u64, SmallVec<[Symbol; 1]>>,
}

impl SymbolTable {
    const LINEAR_LIMIT: usize = 16;

    fn names(&self) -> &[Box<str>] {
        match self {
            Self::Linear(names) => names,
            Self::Indexed(index) => &index.names,
        }
    }

    fn intern(&mut self, name: impl AsRef<str> + Into<Box<str>>) -> Symbol {
        match self {
            Self::Linear(names) => {
                if let Some(index) = names
                    .iter()
                    .position(|entry| entry.as_ref() == name.as_ref())
                {
                    return Symbol::new(index);
                }
                if names.len() < Self::LINEAR_LIMIT {
                    let symbol = Symbol::new(names.len());
                    names.push(name.into());
                    return symbol;
                }
                // Index only larger owners; insertion order never depends on hashing.
                let mut index = IndexedSymbols {
                    names: mem::take(names).into_vec(),
                    candidates: FxHashMap::default(),
                };
                for (slot, entry) in index.names.iter().enumerate() {
                    index
                        .candidates
                        .entry(FxBuildHasher.hash_one(entry.as_ref()))
                        .or_default()
                        .push(Symbol::new(slot));
                }
                let symbol = index.intern(name);
                *self = Self::Indexed(Box::new(index));
                symbol
            }
            Self::Indexed(index) => index.intern(name),
        }
    }

    fn finish(&mut self) {
        if let Self::Indexed(index) = self {
            *self = Self::Linear(SmallVec::from_vec(mem::take(&mut index.names)));
        }
    }
}

impl IndexedSymbols {
    fn intern(&mut self, name: impl AsRef<str> + Into<Box<str>>) -> Symbol {
        let candidates = self
            .candidates
            .entry(FxBuildHasher.hash_one(name.as_ref()))
            .or_default();
        if let Some(&symbol) = candidates
            .iter()
            .find(|symbol| self.names[symbol.index()].as_ref() == name.as_ref())
        {
            return symbol;
        }
        let symbol = Symbol::new(self.names.len());
        self.names.push(name.into());
        candidates.push(symbol);
        symbol
    }
}

/// One lowering owner's vocabulary and flat path segment pool. The lookup index
/// (when needed) is discarded before publication; views never carry bare symbols.
#[derive(Debug, Clone)]
pub(super) struct NameStorage {
    table: SymbolTable,
    segments: SmallVec<[Symbol; 4]>,
}

impl Default for NameStorage {
    fn default() -> Self {
        Self {
            table: SymbolTable::Linear(SmallVec::new()),
            segments: SmallVec::new(),
        }
    }
}

impl NameStorage {
    pub(super) fn intern(&mut self, name: impl AsRef<str> + Into<Box<str>>) -> Symbol {
        self.table.intern(name)
    }

    pub(super) fn store_path(&mut self, path: Path<'_>) -> IdRange<Symbol> {
        let range = IdRange::new(self.segments.len(), path.0.len());
        self.segments
            .extend(path.0.into_iter().map(|name| self.table.intern(name)));
        range
    }

    pub(super) fn resolve(&self, symbol: Symbol) -> &str {
        &self.table.names()[symbol.index()]
    }

    pub(super) fn path(&self, range: IdRange<Symbol>) -> PathNames<'_> {
        PathNames {
            segments: range.get(&self.segments).expect("invalid HIR path range"),
            names: self.table.names(),
            suffix: None,
        }
    }

    pub(super) fn finish(&mut self) {
        self.table.finish();
    }
}

/// Borrowed, source-ordered path names. A terminal can come from a different row
/// than its qualifier, as in `pkg::Pair<i32>::make`.
#[derive(Clone, Copy, Default)]
pub struct PathNames<'a> {
    segments: &'a [Symbol],
    names: &'a [Box<str>],
    suffix: Option<&'a str>,
}

impl<'a> PathNames<'a> {
    /// Creates a one-segment lookup path without allocating syntax.
    pub fn single(name: &'a str) -> Self {
        Self {
            suffix: Some(name),
            ..Self::default()
        }
    }

    pub(super) fn with_terminal(self, name: &'a str) -> Self {
        assert!(self.suffix.is_none());
        Self {
            suffix: Some(name),
            ..self
        }
    }

    pub fn len(self) -> usize {
        self.segments.len() + usize::from(self.suffix.is_some())
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, index: usize) -> Option<&'a str> {
        if index == self.segments.len() {
            return self.suffix;
        }
        Some(&self.names[self.segments.get(index)?.index()])
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = &'a str> + DoubleEndedIterator + 'a {
        (0..self.len()).map(move |index| self.get(index).expect("path index in range"))
    }

    /// Returns the first `len` written names. Panics if `len` exceeds the path length.
    pub fn prefix(self, len: usize) -> Self {
        if len == self.len() {
            self
        } else {
            Self {
                segments: &self.segments[..len],
                suffix: None,
                ..self
            }
        }
    }

    pub fn qualifier(self) -> Self {
        self.prefix(self.len().saturating_sub(1))
    }

    pub fn terminal(self) -> Option<&'a str> {
        self.get(self.len().checked_sub(1)?)
    }

    pub fn single_name(self) -> Option<&'a str> {
        if self.len() == 1 { self.get(0) } else { None }
    }

    pub fn owner_and_member(self) -> Option<(Self, &'a str)> {
        (self.len() > 1).then_some((self.qualifier(), self.terminal()?))
    }
}

impl PartialEq for PathNames<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl Eq for PathNames<'_> {}

impl PartialOrd for PathNames<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PathNames<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.qualifier()
            .iter()
            .cmp(other.qualifier().iter())
            .then_with(|| self.terminal().cmp(&other.terminal()))
    }
}

impl fmt::Debug for PathNames<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl fmt::Display for PathNames<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, name) in self.iter().enumerate() {
            if index > 0 {
                f.write_str("::")?;
            }
            f.write_str(name)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::hir::path::{NameStorage, Path, SymbolTable};

    #[test]
    fn symbols_keep_insertion_order_after_index_promotion_and_freeze() {
        let mut names = NameStorage::default();
        let vocabulary = (0..=SymbolTable::LINEAR_LIMIT)
            .map(|i| format!("name{i}"))
            .collect::<Vec<_>>();
        for (index, name) in vocabulary.iter().enumerate() {
            assert_eq!(names.intern(name.clone()).index(), index);
        }
        assert_eq!(names.intern(vocabulary[1].clone()).index(), 1);
        let path = names.store_path(
            vocabulary
                .iter()
                .rev()
                .map(String::as_str)
                .collect::<Path<'_>>(),
        );
        names.finish();
        assert!(matches!(names.table, SymbolTable::Linear(_)));
        assert!(names.path(path).iter().rev().eq(vocabulary.iter()));
    }
}
