//! Read-only pattern classification and explicitly stored children.

use crate::ast::{
    borrow::Ast,
    expr::{
        Literal, PathExpr, Pattern, PatternBound, PatternField, PatternLiteral, PositionalPattern,
        RangeOp,
    },
    misc::Name,
    site::ListEntry,
    views::PatternBoundView,
};
use kagari_base::span::Span;

impl<'a> Ast<'a, Pattern> {
    pub fn is_or(self) -> bool {
        matches!(self.node, Pattern::Or(_))
    }

    pub fn is_struct(self) -> bool {
        matches!(self.node, Pattern::Struct(_))
    }

    pub fn is_tuple_struct(self) -> bool {
        matches!(self.node, Pattern::TupleStruct(_))
    }

    pub fn is_tuple(self) -> bool {
        matches!(self.node, Pattern::Tuple(_))
    }

    pub fn is_grouped(self) -> bool {
        matches!(self.node, Pattern::Grouped(_))
    }

    pub fn has_rest(self) -> bool {
        matches!(self.node, Pattern::Struct(pattern) if pattern.rest.is_some())
            || self.rest_index().is_some()
    }

    /// Exact `..` token in `Point { x, .. }`, excluding a trailing comma.
    /// Positional and nested rests do not belong to this field list.
    pub fn field_rest_span(self) -> Option<Span> {
        let Pattern::Struct(pattern) = self.node else {
            return None;
        };
        Some(self.with(&pattern.rest.as_ref()?.dots).body_span())
    }

    pub fn is_wildcard(self) -> bool {
        matches!(self.node, Pattern::Wildcard(_))
            || self
                .path()
                .and_then(|path| path.name_text())
                .is_some_and(|name| name == "_")
    }

    pub fn path(self) -> Option<Ast<'a, PathExpr>> {
        match self.node {
            Pattern::Path(path) => Some(self.with::<PathExpr>(path)),
            Pattern::TupleStruct(pattern) => Some(self.with(&pattern.path)),
            Pattern::Struct(pattern) => Some(self.with(&pattern.path)),
            _ => None,
        }
    }

    pub fn literal(self) -> Option<Ast<'a, PatternLiteral>> {
        match self.node {
            Pattern::Literal(literal) => Some(self.with(literal)),
            _ => None,
        }
    }

    fn positional_entries(self) -> &'a [ListEntry<PositionalPattern>] {
        match self.node {
            Pattern::Tuple(pattern) => &pattern.elements.entries,
            Pattern::TupleStruct(pattern) => &pattern.elements.entries,
            _ => &[],
        }
    }

    /// Written commas in a tuple or constructor pattern, including trailing
    /// separators and missing elements. In `Pair((a, b), ..)` only the comma
    /// after the inner tuple belongs to the constructor.
    pub fn positional_commas(self) -> impl Iterator<Item = Span> + 'a {
        self.positional_entries().iter().filter_map(move |entry| {
            let token = entry.separator.as_ref()?.as_ref()?;
            Some(self.with(token).body_span())
        })
    }

    /// Number of explicit positional children before `..`; nested rests do not count.
    pub fn rest_index(self) -> Option<usize> {
        self.positional_entries()
            .iter()
            .filter_map(|entry| entry.element.as_ref())
            .position(|entry| matches!(entry, PositionalPattern::Rest(_)))
    }

    pub fn elements(self) -> impl Iterator<Item = Ast<'a, Pattern>> {
        let (first, entries, alternatives) = match self.node {
            Pattern::Or(pattern) => (
                pattern.first.as_ref(),
                &[][..],
                pattern.alternatives.as_slice(),
            ),
            Pattern::Grouped(pattern) => (pattern.pattern.as_ref(), &[][..], &[][..]),
            _ => (None, self.positional_entries(), &[][..]),
        };
        first
            .into_iter()
            .chain(
                entries
                    .iter()
                    .filter_map(|entry| match entry.element.as_ref()? {
                        PositionalPattern::Pattern(pattern) => Some(pattern),
                        PositionalPattern::Rest(_) => None,
                    }),
            )
            .chain(
                alternatives
                    .iter()
                    .filter_map(|alternative| alternative.pattern.as_ref()),
            )
            .map(move |pattern| self.with(pattern))
    }

    pub fn fields(self) -> impl Iterator<Item = Ast<'a, PatternField>> {
        let entries = match self.node {
            Pattern::Struct(pattern) => pattern.fields.entries.as_ref(),
            _ => &[],
        };
        entries
            .iter()
            .filter_map(move |entry| entry.element.as_ref().map(|field| self.with(field)))
    }

    pub fn range_inclusive(self) -> Option<bool> {
        match self.node {
            Pattern::Range(range) => Some(range.operator.operation == RangeOp::Inclusive),
            _ => None,
        }
    }

    /// The lower and upper endpoints, preserving missing positions in recovered ranges.
    pub fn range_bounds(self) -> Option<[Option<PatternBoundView<'a>>; 2]> {
        let Pattern::Range(range) = self.node else {
            return None;
        };
        Some([&range.start, &range.end].map(|bound| {
            bound.as_ref().map(|bound| match bound {
                PatternBound::Literal(literal) => PatternBoundView::Literal(self.with(literal)),
                PatternBound::Path(path) => PatternBoundView::Path(self.with(path)),
            })
        }))
    }
}

impl<'a> Ast<'a, PatternLiteral> {
    pub fn is_negative(self) -> bool {
        self.node.minus.is_some()
    }

    pub fn magnitude(self) -> Ast<'a, Literal> {
        self.with(&self.node.value)
    }
}

impl<'a> Ast<'a, PatternField> {
    required_child!(name, Name, name);

    /// True for `Point { x }`, false for both `x: binding` and a recovered `x:`.
    pub fn is_shorthand(self) -> bool {
        self.node.pattern.is_none()
    }

    pub fn pattern(self) -> Option<Ast<'a, Pattern>> {
        self.node
            .pattern
            .as_ref()?
            .pattern
            .as_ref()
            .map(|pattern| self.with(pattern))
    }
}
