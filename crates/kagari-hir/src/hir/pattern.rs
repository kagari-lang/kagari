//! Match and binding patterns, with owner-qualified links into the same body.

use std::num::NonZeroU32;

use smallvec::SmallVec;

use crate::hir::{
    expr::literal::Literal,
    ids::{ExprId, LocalId, PatternId},
    path::{NameStorage, Path, PathNames, Symbol},
    stmt::{IdRange, LocalExprSlot, LocalSlot},
};

/// A pattern decoded from its body without copying child lists, paths or literals.
#[derive(Debug, Clone, Copy)]
pub struct PatternView<'a> {
    pub kind: PatternKind<'a>,
}

/// Unresolved pattern syntax. For example, `(x, .., z)` visits `x` then `z`
/// with `rest == Some(1)`, and `Point { x, .. }` visits the shorthand `x` binding.
/// Bare names carry provisional local IDs; resolution may select a unit variant
/// or unit struct constructor outside ordinary declarations. Grouping adds no row.
#[derive(Debug, Clone, Copy)]
pub enum PatternKind<'a> {
    /// A missing or rejected pattern, for example after the colon in `Point { x: }`
    /// or an unsupported `Tag::<bool>`. This binds no name and proves no coverage.
    Missing,
    Wildcard,
    Or(PatternList<'a>),
    Range {
        start: PatternBound<'a>,
        end: PatternBound<'a>,
        inclusive: bool,
    },
    Name {
        local: LocalId,
    },
    Literal(&'a PatternLiteral),
    Tuple(PositionalPatterns<'a>),
    Struct {
        path: PathNames<'a>,
        fields: PatternFields<'a>,
        has_rest: bool,
    },
    /// A qualified bare path or a positional constructor pattern. Resolution
    /// determines the target; [`PositionalPatterns::is_bare`] distinguishes the forms.
    EnumVariant {
        path: PathNames<'a>,
        fields: PositionalPatterns<'a>,
    },
}

/// Explicit pattern links in source order, excluding rest markers.
#[derive(Debug, Clone, Copy)]
pub struct PatternList<'a> {
    owner: PatternId,
    slots: &'a [LocalSlot<PatternId>],
}

impl<'a> PatternList<'a> {
    pub(super) fn new(owner: PatternId, slots: &'a [LocalSlot<PatternId>]) -> Self {
        Self { owner, slots }
    }

    pub fn len(self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(self) -> bool {
        self.slots.is_empty()
    }

    pub fn first(self) -> Option<PatternId> {
        self.iter().next()
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = PatternId> + DoubleEndedIterator + 'a {
        self.slots
            .iter()
            .map(move |slot| qualify(self.owner, *slot))
    }
}

/// Explicit positional children, with the number written before `..` if present.
#[derive(Debug, Clone, Copy)]
pub struct PositionalPatterns<'a> {
    pub elements: PatternList<'a>,
    pub rest: Option<usize>,
    pub(super) bare: bool,
}

impl PositionalPatterns<'_> {
    /// No argument list, including a bare name resolved as a constructor.
    pub fn empty(owner: PatternId) -> Self {
        Self {
            elements: PatternList::new(owner, &[]),
            rest: None,
            bare: true,
        }
    }

    /// True for `api::Token`, false for `api::Token()`, `Token(..)` and tuples.
    pub fn is_bare(self) -> bool {
        self.bare
    }

    /// Maps the written children onto a known shape. No rest means exact arity.
    pub fn slots(self, arity: usize) -> Option<impl ExactSizeIterator<Item = usize>> {
        let gap = arity.checked_sub(self.elements.len())?;
        if gap != 0 && self.rest.is_none() {
            return None;
        }
        let rest = self.rest;
        Some((0..self.elements.len()).map(move |i| {
            if rest.is_some_and(|rest| i >= rest) {
                i + gap
            } else {
                i
            }
        }))
    }
}

/// Written field selection and its nested pattern. In `Point { x: n }`,
/// `name` is `x` and `pattern` links the provisional `n` binding.
#[derive(Debug, Clone, Copy)]
pub struct PatternField<'a> {
    pub name: &'a str,
    pub pattern: PatternId,
}

/// Borrowed struct or named variant fields, visited in source order.
#[derive(Debug, Clone, Copy)]
pub struct PatternFields<'a> {
    owner: PatternId,
    fields: &'a [StoredPatternField],
    names: &'a NameStorage,
}

impl<'a> PatternFields<'a> {
    pub(super) fn new(
        owner: PatternId,
        fields: &'a [StoredPatternField],
        names: &'a NameStorage,
    ) -> Self {
        Self {
            owner,
            fields,
            names,
        }
    }

    pub fn len(self) -> usize {
        self.fields.len()
    }

    pub fn is_empty(self) -> bool {
        self.fields.is_empty()
    }

    pub fn iter(
        self,
    ) -> impl ExactSizeIterator<Item = PatternField<'a>> + DoubleEndedIterator + 'a {
        self.fields.iter().map(move |field| PatternField {
            name: self.names.resolve(field.name),
            pattern: qualify(self.owner, field.pattern),
        })
    }
}

fn qualify(owner: PatternId, slot: LocalSlot<PatternId>) -> PatternId {
    PatternId::new(owner.arena(), owner.owner(), slot.index())
}

/// Literal magnitude and source sign, checked together against the expected scalar domain.
#[derive(Debug, Clone)]
pub struct PatternLiteral {
    pub value: Literal,
    pub negative: bool,
}

/// Unchecked range endpoint syntax, not an evaluated scalar.
#[derive(Debug, Clone, Copy)]
pub enum PatternBound<'a> {
    Literal(&'a PatternLiteral),
    Path(PathNames<'a>),
    /// An applied or explicitly qualified path, retained as a body path expression
    /// for diagnostics; it cannot be evaluated as a range bound.
    NonPlainPath(ExprId),
    Missing,
}

/// Transient construction input; the allocator checks and compacts all links before publishing a row.
pub(crate) enum LoweredPattern<'a> {
    Missing,
    Wildcard,
    Or(SmallVec<[PatternId; 4]>),
    Range {
        start: LoweredPatternBound<'a>,
        end: LoweredPatternBound<'a>,
        inclusive: bool,
    },
    Name {
        local: LocalId,
    },
    Literal(PatternLiteral),
    Tuple(LoweredPositionalPatterns),
    Struct {
        path: Path<'a>,
        fields: SmallVec<[LoweredPatternField; 4]>,
        has_rest: bool,
    },
    EnumVariant {
        path: Path<'a>,
        fields: Option<LoweredPositionalPatterns>,
    },
}

pub(crate) struct LoweredPositionalPatterns {
    pub(crate) elements: SmallVec<[PatternId; 4]>,
    pub(crate) rest: Option<usize>,
}

pub(crate) enum LoweredPatternBound<'a> {
    Literal(PatternLiteral),
    Path(Path<'a>),
    NonPlainPath(ExprId),
    Missing,
}

pub(crate) struct LoweredPatternField {
    pub(crate) name: String,
    pub(crate) pattern: PatternId,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Pattern {
    Missing,
    Wildcard,
    Or(IdRange<LocalSlot<PatternId>>),
    Range {
        start: StoredPatternBound,
        end: StoredPatternBound,
        inclusive: bool,
    },
    Name(LocalSlot<LocalId>),
    Literal(LocalSlot<PatternLiteralSlot>),
    Tuple(StoredPositionalPatterns),
    Struct {
        path: IdRange<Symbol>,
        fields: IdRange<StoredPatternField>,
        has_rest: bool,
    },
    EnumVariant {
        path: IdRange<Symbol>,
        fields: Option<StoredPositionalPatterns>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct StoredPositionalPatterns {
    pub(super) elements: IdRange<LocalSlot<PatternId>>,
    pub(super) rest: Option<NonZeroU32>,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum StoredPatternBound {
    Literal(LocalSlot<PatternLiteralSlot>),
    Path(IdRange<Symbol>),
    NonPlainPath(LocalExprSlot),
    Missing,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum PatternLiteralSlot {}

#[derive(Debug, Clone, Copy)]
pub(super) struct StoredPatternField {
    pub(super) name: Symbol,
    pub(super) pattern: LocalSlot<PatternId>,
}

const _: () = assert!(size_of::<Pattern>() <= 40);
const _: () = assert!(size_of::<StoredPatternField>() == 8);
