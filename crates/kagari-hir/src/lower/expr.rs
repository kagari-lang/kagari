//! Expression transformations and node origins; parentheses do not allocate HIR nodes.

use crate::{
    hir::{
        expr::{
            ClosureParam, CollectionForm, Condition, FieldInit, LoweredExpr, LoweredExprPath,
            MatchArm,
            literal::{Literal, LiteralKind},
            ops::PrefixOp,
        },
        ids::ExprId,
        path::Path,
        ty::LoweredType,
    },
    lower::{
        context::{Lowerer, lower_binary_op, missing_span, syntax_span, token_span},
        ty::{lower_path, path_names},
    },
};
use kagari_syntax::ast::{
    borrow::Ast,
    expr::{PathExpr, PrefixOp as AstPrefixOp},
    misc::GenericArgList,
    views::{ConditionView, ExprView, StringPartView},
};

use kagari_source::literal::decode_string_fragment_with_cancellation;

mod format;
mod literal;
mod pattern;

use smallvec::SmallVec;

pub(super) fn lower_plain_path(path: Ast<'_, PathExpr>) -> Option<Path<'_>> {
    if path.generic_args().is_some() || path.qualified_type().is_some() {
        return None;
    }
    Some(lower_path(path.path()))
}

/// An explicit separator after the arguments reserves a member position,
/// including when the name is still missing.
fn applied_member(path: Ast<'_, PathExpr>) -> Option<&str> {
    match path.data() {
        PathExpr::Applied(applied) if applied.member.is_some() => {
            Some(path.name().map_or("", |name| name.source_text()))
        }
        _ => None,
    }
}

/// Names retained by constructor pattern lookup.
pub(super) fn lower_written_path(path: Ast<'_, PathExpr>) -> Path<'_> {
    if let Some(qualified) = path.qualified_type() {
        return qualified
            .member()
            .into_iter()
            .map(|name| name.source_text())
            .collect();
    }
    path.path()
        .into_iter()
        .flat_map(path_names)
        .chain(applied_member(path))
        .collect()
}

impl Lowerer {
    fn lower_expr_path<'a>(
        &mut self,
        path: Option<Ast<'a, PathExpr>>,
        constructor_args: Option<Ast<'_, GenericArgList>>,
    ) -> LoweredExprPath<'a> {
        let base = path.and_then(|path| path.path());
        if let Some(qualified) = path.and_then(|path| path.qualified_type()) {
            let projection = self.lower_qualified_type(&qualified);
            let constructor_application = constructor_args.map(|args| {
                let mut span = syntax_span(&args);
                span.start = syntax_span(&qualified).start;
                let kind = self.applied_type_kind(None, args);
                self.alloc_type(span, kind)
            });
            return LoweredExprPath::Qualified {
                projection,
                constructor_application,
            };
        }
        let Some(arguments) = constructor_args.or_else(|| path?.generic_args()) else {
            return LoweredExprPath::Plain(lower_path(base));
        };
        let mut span = syntax_span(&arguments);
        if let Some(path) = path {
            span.start = syntax_span(&path).start;
        }
        let kind = self.applied_type_kind(base, arguments);
        LoweredExprPath::Applied {
            application: self.alloc_type(span, kind),
            member: path.and_then(applied_member).map(str::to_owned),
        }
    }

    fn lower_condition(&mut self, condition: Option<ConditionView<'_>>) -> Condition {
        match condition {
            Some(ConditionView::Binding(binding)) => Condition::Binding {
                pattern: binding
                    .pattern()
                    .map(|pattern| self.lower_pattern(&pattern))
                    .unwrap_or_else(|| self.missing_pattern(&binding.data().pattern)),
                initializer: binding
                    .initializer()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            Some(ConditionView::Expression(expr)) => Condition::Expr(self.lower_expr(&expr)),
            None => Condition::Expr(self.missing_expr()),
        }
    }

    /// Lowers one expression recursively and retains its node origin.
    ///
    /// Parentheses return the inner ID directly. Interpolation becomes string/format
    /// parts, constructor shorthand creates name expressions, and calls retain callee,
    /// arguments and explicit types separately. Cancellation produces a missing node;
    /// the enclosing analysis operation must reject cancelled publication.
    pub(crate) fn lower_expr(&mut self, expr: &ExprView<'_>) -> ExprId {
        if self.cancel.check().is_err() {
            return self.missing_expr();
        }
        let kind = match expr {
            ExprView::BlockExpr(block) => LoweredExpr::Block(self.lower_block(block)),
            ExprView::PathExpr(path) => LoweredExpr::Name {
                path: self.lower_expr_path(Some(*path), None),
            },
            ExprView::InterpolatedString(string) => {
                let mut parts = SmallVec::new();
                for part in string.parts() {
                    match part {
                        StringPartView::Text(token) => {
                            let Ok(text) = decode_string_fragment_with_cancellation(
                                token.text(),
                                &self.cancel,
                            ) else {
                                return self.missing_expr();
                            };
                            let text =
                                text.expect("FormatText tokens have validated literal syntax");
                            parts.push(self.alloc_expr(
                                token.body_span(),
                                LoweredExpr::Literal(Literal {
                                    kind: LiteralKind::String,
                                    text,
                                }),
                            ));
                        }
                        StringPartView::Hole(part) => {
                            // An invalid hole already has a syntax diagnostic. Only
                            // lower actual names so later holes are checked normally.
                            let Some(path) = part.path() else {
                                continue;
                            };
                            let expr = self.lower_expr(&ExprView::PathExpr(path));
                            parts.push(self.format_part(part, expr));
                        }
                    }
                }
                LoweredExpr::InterpolatedString(parts)
            }
            ExprView::Error(_) => LoweredExpr::Missing,
            ExprView::Literal(literal) => self.lower_literal_expr(literal),
            ExprView::ParenExpr(paren) => {
                return paren
                    .expr()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr());
            }
            ExprView::AwaitExpr(node) => LoweredExpr::Await {
                expr: node
                    .expr()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            ExprView::PropagateExpr(node) => LoweredExpr::Propagate {
                expr: node
                    .expr()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            ExprView::CastExpr(cast) => LoweredExpr::Cast {
                expr: cast
                    .expr()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                target: cast
                    .ty()
                    .map(|ty| self.lower_type(&ty))
                    .unwrap_or_else(|| self.synthetic_named_type("<missing>")),
            },
            ExprView::PrefixExpr(prefix) => LoweredExpr::Prefix {
                op: match prefix.operator() {
                    Some(AstPrefixOp::Negate) => PrefixOp::Neg,
                    Some(AstPrefixOp::Not) => PrefixOp::Not,
                    None => return self.missing_expr(),
                },
                expr: prefix
                    .expr()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            ExprView::BinaryExpr(binary) => LoweredExpr::Binary {
                lhs: binary
                    .lhs()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                op: match binary.operator() {
                    Some(operator) => lower_binary_op(operator),
                    None => return self.missing_expr(),
                },
                rhs: binary
                    .rhs()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            ExprView::RangeExpr(range) => LoweredExpr::Range {
                start: range.start().map(|expr| self.lower_expr(&expr)),
                end: range.data().end.as_ref().map(|slot| {
                    range
                        .end()
                        .map(|expr| self.lower_expr(&expr))
                        .unwrap_or_else(|| {
                            self.alloc_expr(missing_span(slot), LoweredExpr::Missing)
                        })
                }),
                inclusive: range.inclusive(),
            },

            ExprView::CallExpr(call) => LoweredExpr::Call {
                type_args: call
                    .generic_args()
                    .map(|args| args.args().map(|ty| self.lower_type(&ty)).collect()),
                callee: call
                    .callee()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                args: call
                    .args()
                    .map(|arg| self.lower_expr(&arg))
                    .collect::<SmallVec<[_; 4]>>(),
            },
            ExprView::FieldExpr(field) => LoweredExpr::Field {
                receiver: field
                    .receiver()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                name: field.name_text().unwrap_or_default(),
            },
            ExprView::IndexExpr(index) => LoweredExpr::Index {
                receiver: index
                    .receiver()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                index: index
                    .index()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            ExprView::IfExpr(if_expr) => LoweredExpr::If {
                condition: self.lower_condition(if_expr.condition()),
                then_branch: match if_expr.then_branch() {
                    Some(block) => self.lower_block(&block),
                    None => self.reserve_block(syntax_span(if_expr)),
                },
                else_branch: if_expr.else_branch().map(|expr| self.lower_expr(&expr)),
            },
            ExprView::StructExpr(struct_expr) => LoweredExpr::StructInit {
                path: self.lower_expr_path(struct_expr.path(), struct_expr.generic_args()),
                fields: struct_expr
                    .field_list()
                    .fields()
                    .map(|field| FieldInit {
                        name: field.name_text().unwrap_or_default(),
                        value: field
                            .value()
                            .map(|expr| self.lower_expr(&expr))
                            .unwrap_or_else(|| {
                                if let Some(value) = &field.data().value {
                                    return self.alloc_expr(
                                        missing_span(&value.expression),
                                        LoweredExpr::Missing,
                                    );
                                }
                                let Some(name) = field.name() else {
                                    return self.missing_expr();
                                };
                                let span = token_span(&name);
                                self.alloc_expr(
                                    span,
                                    LoweredExpr::Name {
                                        path: LoweredExprPath::Plain(Path::single(
                                            name.source_text(),
                                        )),
                                    },
                                )
                            }),
                    })
                    .collect::<SmallVec<[_; 4]>>(),
                base: struct_expr.field_list().update_base().map(|base| {
                    base.value()
                        .map(|expr| self.lower_expr(&expr))
                        .unwrap_or_else(|| {
                            self.alloc_expr(missing_span(&base.data().value), LoweredExpr::Missing)
                        })
                }),
            },
            ExprView::MatchExpr(match_expr) => LoweredExpr::Match {
                scrutinee: match_expr
                    .scrutinee()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                arms: match_expr
                    .arms()
                    .arms()
                    .map(|arm| MatchArm {
                        pattern: arm
                            .pattern()
                            .map(|pattern| self.lower_pattern(&pattern))
                            .unwrap_or_else(|| self.missing_pattern(&arm.data().pattern)),
                        guard: arm.guard().map(|expr| self.lower_expr(&expr)),
                        expr: arm
                            .expr()
                            .map(|expr| self.lower_expr(&expr))
                            .unwrap_or_else(|| self.missing_expr()),
                    })
                    .collect::<SmallVec<[_; 4]>>(),
            },
            ExprView::ReturnExpr(node) => {
                LoweredExpr::Return(node.expr().map(|expr| self.lower_expr(&expr)))
            }
            ExprView::WhileExpr(node) => LoweredExpr::While {
                condition: self.lower_condition(node.condition()),
                body: match node.body() {
                    Some(body) => self.lower_block(&body),
                    None => self.reserve_block(syntax_span(node)),
                },
            },
            ExprView::ForExpr(node) => LoweredExpr::For {
                pattern: node
                    .pattern()
                    .map(|pattern| self.lower_pattern(&pattern))
                    .unwrap_or_else(|| self.missing_pattern(&node.data().pattern)),
                iterable: node
                    .iterable()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr()),
                body: match node.body() {
                    Some(body) => self.lower_block(&body),
                    None => self.reserve_block(syntax_span(node)),
                },
            },
            ExprView::BreakExpr(node) => {
                LoweredExpr::Break(node.expr().map(|expr| self.lower_expr(&expr)))
            }
            ExprView::ContinueExpr(_) => LoweredExpr::Continue,
            ExprView::LoopExpr(loop_expr) => LoweredExpr::Loop {
                body: loop_expr
                    .body()
                    .map(|body| self.lower_block(&body))
                    .unwrap_or_else(|| self.reserve_block(syntax_span(loop_expr))),
            },
            ExprView::AsyncBlockExpr(block) => LoweredExpr::AsyncBlock {
                body: block
                    .body()
                    .map(|body| self.lower_expr(&ExprView::BlockExpr(body)))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            ExprView::ClosureExpr(closure) => LoweredExpr::Closure {
                is_async: closure.is_async(),
                params: closure
                    .params()
                    .map(|param| {
                        let name = param.name();
                        let span = name
                            .as_ref()
                            .map(token_span)
                            .unwrap_or_else(|| syntax_span(&param));
                        ClosureParam {
                            local: self.alloc_local(
                                span,
                                name.and_then(|name| name.text()).unwrap_or_default(),
                            ),
                            ty: param.ty().map(|ty| self.lower_type(&ty)),
                        }
                    })
                    .collect(),
                body: closure
                    .body()
                    .map(|body| self.lower_expr(&body))
                    .unwrap_or_else(|| self.missing_expr()),
            },
            ExprView::TupleExpr(tuple) => LoweredExpr::Tuple(
                tuple
                    .elements()
                    .map(|expr| self.lower_expr(&expr))
                    .collect::<SmallVec<[_; 4]>>(),
            ),
            ExprView::CollectionExpr(node) => {
                let target = if let Some(path) = node.path() {
                    let kind = match path.generic_args() {
                        Some(args) => self.applied_type_kind(path.path(), args),
                        None => LoweredType::Named(lower_path(path.path())),
                    };
                    self.alloc_type(syntax_span(&path), kind)
                } else {
                    self.synthetic_named_type("<missing>")
                };
                let mut operands = SmallVec::new();
                let mut push = |operand: Option<ExprView<'_>>| {
                    operands.push(
                        operand
                            .map(|e| self.lower_expr(&e))
                            .unwrap_or_else(|| self.missing_expr()),
                    );
                };
                let form = if node.is_repeat() {
                    push(node.repeat_value());
                    push(node.repeat_count());
                    CollectionForm::Repeat
                } else if node.is_entries() {
                    for entry in node.entries() {
                        push(entry.key());
                        push(entry.value());
                    }
                    CollectionForm::Entries
                } else {
                    for item in node.elements() {
                        push(Some(item));
                    }
                    if operands.is_empty() {
                        CollectionForm::Empty
                    } else {
                        CollectionForm::Elements
                    }
                };
                LoweredExpr::Collection {
                    target,
                    form,
                    operands,
                }
            }
            ExprView::ArrayExpr(array) if array.is_repeat() => {
                let mut elements = array.elements();
                let value = elements
                    .next()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr());
                let count = elements
                    .next()
                    .map(|expr| self.lower_expr(&expr))
                    .unwrap_or_else(|| self.missing_expr());
                LoweredExpr::ArrayRepeat { value, count }
            }
            ExprView::ArrayExpr(array) => LoweredExpr::Array {
                elements: array
                    .elements()
                    .map(|expr| self.lower_expr(&expr))
                    .collect::<SmallVec<[_; 4]>>(),
                element_type: None,
            },
        };

        self.alloc_expr(syntax_span(expr), kind)
    }
}
