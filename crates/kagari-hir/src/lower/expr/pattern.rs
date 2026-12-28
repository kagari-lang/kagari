//! Pattern construction, shorthand binding expansion and constructor path syntax.

use crate::{
    hir::{
        ids::PatternId,
        pattern::{
            LoweredPattern, LoweredPatternBound, LoweredPatternField, LoweredPositionalPatterns,
            PatternLiteral,
        },
    },
    lower::{
        context::{Lowerer, syntax_span, token_span},
        expr::{lower_plain_path, lower_written_path},
    },
};
use kagari_syntax::ast::{
    borrow::Ast,
    expr::{self, Pattern},
    views::{ExprView, PatternBoundView},
};

impl Lowerer {
    /// Collapses grouping, allocates nested patterns/local IDs and preserves constructor/name sites for later resolution.
    pub(crate) fn lower_pattern(&mut self, pattern: &Ast<'_, Pattern>) -> PatternId {
        if pattern.is_grouped()
            && let Some(inner) = pattern.elements().next()
        {
            return self.lower_pattern(&inner);
        }
        let span = syntax_span(pattern);
        let kind = if pattern.is_or() {
            LoweredPattern::Or(
                pattern
                    .elements()
                    .map(|element| self.lower_pattern(&element))
                    .collect(),
            )
        } else if let Some(inclusive) = pattern.range_inclusive() {
            let [start, end] =
                pattern
                    .range_bounds()
                    .expect("range pattern")
                    .map(|bound| match bound {
                        Some(PatternBoundView::Literal(literal)) => {
                            LoweredPatternBound::Literal(self.lower_pattern_literal(literal))
                        }
                        Some(PatternBoundView::Path(path)) => {
                            if let Some(names) = lower_plain_path(path) {
                                LoweredPatternBound::Path(names)
                            } else {
                                LoweredPatternBound::NonPlainPath(
                                    self.lower_expr(&ExprView::PathExpr(path)),
                                )
                            }
                        }
                        None => LoweredPatternBound::Missing,
                    });
            LoweredPattern::Range {
                start,
                end,
                inclusive,
            }
        } else if pattern.is_wildcard() {
            LoweredPattern::Wildcard
        } else if pattern.is_struct() {
            LoweredPattern::Struct {
                path: pattern.path().map(lower_written_path).unwrap_or_default(),
                fields: pattern
                    .fields()
                    .map(|field| {
                        let name = field
                            .name()
                            .and_then(|name| name.text())
                            .unwrap_or_default();
                        let pattern = if let Some(nested) = field.pattern() {
                            self.lower_pattern(&nested)
                        } else if let Some(nested) = &field.data().pattern {
                            self.missing_pattern(&nested.pattern)
                        } else {
                            let field_span =
                                field.name().map(|name| token_span(&name)).unwrap_or(span);
                            let local = self.alloc_local(field_span, name.clone());
                            self.alloc_pattern(field_span, LoweredPattern::Name { local })
                        };
                        LoweredPatternField { name, pattern }
                    })
                    .collect(),
                has_rest: pattern.has_rest(),
            }
        } else if pattern.is_tuple_struct() {
            LoweredPattern::EnumVariant {
                path: pattern.path().map(lower_written_path).unwrap_or_default(),
                fields: Some(self.lower_positional(*pattern)),
            }
        } else if pattern.is_tuple() {
            LoweredPattern::Tuple(self.lower_positional(*pattern))
        } else if let Some(path) = pattern.path() {
            // A rejected application must not become a binding or a bare constructor.
            let Some(names) = lower_plain_path(path) else {
                return self.alloc_pattern(span, LoweredPattern::Missing);
            };
            if names.is_qualified() {
                LoweredPattern::EnumVariant {
                    path: names,
                    fields: None,
                }
            } else {
                let binding_span = path
                    .path()
                    .and_then(|path| path.segments().last())
                    .map(|name| token_span(&name))
                    .unwrap_or(span);
                LoweredPattern::Name {
                    local: self.alloc_local(
                        binding_span,
                        names.into_single_name().unwrap_or_default().into_owned(),
                    ),
                }
            }
        } else if let Some(literal) = pattern.literal() {
            LoweredPattern::Literal(self.lower_pattern_literal(literal))
        } else {
            LoweredPattern::Missing
        };

        self.alloc_pattern(span, kind)
    }

    fn lower_positional(&mut self, pattern: Ast<'_, Pattern>) -> LoweredPositionalPatterns {
        LoweredPositionalPatterns {
            rest: pattern.rest_index(),
            elements: pattern.elements().map(|p| self.lower_pattern(&p)).collect(),
        }
    }

    fn lower_pattern_literal(&mut self, literal: Ast<'_, expr::PatternLiteral>) -> PatternLiteral {
        PatternLiteral {
            value: self.lower_literal(&literal.magnitude()),
            negative: literal.is_negative(),
        }
    }
}
