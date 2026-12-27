//! Admission and one-time encoding into the owning body's expression storage.

use kagari_base::span::Span;

use crate::hir::{
    expr::{
        Condition, ExprView, LoweredExpr, LoweredExprPath,
        storage::{
            Expr, ExprPools, ExtraExprPools, StoredClosureParam, StoredCondition, StoredExprPath,
            StoredFieldInit, StoredMatchArm,
        },
    },
    ids::{ExprId, HirOwner, LoweringId, TypeRefId},
    nodes::storage::{Body, BodyBuilder, ty::checked_slot as checked_type_slot},
    path::NameStorage,
    stmt::{IdRange, LocalExprSlot, LocalSlot},
    ty::TypeSlot,
};

#[derive(Debug, Default)]
pub(super) struct ExprPoolsBuilder {
    links: Vec<LocalExprSlot>,
    extra: Option<Box<ExtraExprPoolsBuilder>>,
}

#[derive(Debug, Default)]
struct ExtraExprPoolsBuilder {
    call_types: Vec<TypeSlot>,
    arms: Vec<StoredMatchArm>,
    fields: Vec<StoredFieldInit>,
    params: Vec<StoredClosureParam>,
}

impl ExprPoolsBuilder {
    pub(super) fn freeze(self) -> ExprPools {
        ExprPools {
            links: self.links.into_boxed_slice(),
            extra: self.extra.map(|extra| {
                Box::new(ExtraExprPools {
                    call_types: extra.call_types.into_boxed_slice(),
                    arms: extra.arms.into_boxed_slice(),
                    fields: extra.fields.into_boxed_slice(),
                    params: extra.params.into_boxed_slice(),
                })
            }),
        }
    }
}

impl BodyBuilder {
    pub(crate) fn alloc_expr(&mut self, span: Span, input: LoweredExpr<'_>) -> ExprId {
        let row = self.encode_expr(self.arena, self.owner, input);
        ExprId::new(self.arena, self.owner, self.exprs.push(row, span))
    }

    fn encode_expr(&mut self, arena: LoweringId, owner: HirOwner, input: LoweredExpr<'_>) -> Expr {
        macro_rules! slot {
            ($id:expr, $rows:ident) => {{
                let id = $id;
                assert!(
                    id.arena() == arena
                        && id.owner() == owner
                        && id.index() < self.$rows.nodes().len(),
                    concat!(
                        "foreign or invalid HIR expression child: ",
                        stringify!($rows)
                    ),
                );
                LocalSlot::new(id.index())
            }};
        }

        let expr = |id: ExprId| slot!(id, exprs);
        let map_condition = |condition: Condition| match condition {
            Condition::Expr(value) => StoredCondition {
                pattern: None,
                value: expr(value),
            },
            Condition::Binding {
                pattern,
                initializer,
            } => StoredCondition {
                pattern: Some(slot!(pattern, patterns)),
                value: expr(initializer),
            },
        };
        let type_count = self.types.as_ref().map_or(0, |types| types.len());
        let ty = |id: TypeRefId| checked_type_slot(arena, owner, type_count, id);
        let pools = &mut self.expr_pools;
        let names = &mut self.names;
        match input {
            LoweredExpr::Missing => Expr::Missing,
            LoweredExpr::Cast {
                expr: value,
                target,
            } => Expr::Cast {
                expr: expr(value),
                target: ty(target),
            },
            LoweredExpr::InterpolatedString(parts) => {
                Expr::InterpolatedString(append(&mut pools.links, parts.into_iter().map(expr)))
            }
            LoweredExpr::FormatPart { expr: value, debug } => Expr::FormatPart {
                expr: expr(value),
                debug,
            },
            LoweredExpr::Name { path } => {
                let path = encode_path(path, ty, names);
                // `f::<T>` looks up f as a value. `Owner<T>::f` still needs Owner as a type.
                if let StoredExprPath::Applied {
                    application,
                    member: None,
                } = path
                {
                    self.types
                        .as_mut()
                        .expect("checked application slot")
                        .mark_value_application(application);
                }
                Expr::Name { path }
            }
            LoweredExpr::Literal(literal) => Expr::Literal(literal),
            LoweredExpr::Await { expr: value } => Expr::Await { expr: expr(value) },
            LoweredExpr::Propagate { expr: value } => Expr::Propagate { expr: expr(value) },
            LoweredExpr::Prefix { op, expr: value } => Expr::Prefix {
                op,
                expr: expr(value),
            },
            LoweredExpr::Binary { lhs, op, rhs } => Expr::Binary {
                lhs: expr(lhs),
                op,
                rhs: expr(rhs),
            },
            LoweredExpr::Range {
                start,
                end,
                inclusive,
            } => Expr::Range {
                start: start.map(expr),
                end: end.map(expr),
                inclusive,
            },
            LoweredExpr::Call {
                callee,
                args,
                type_args,
            } => Expr::Call {
                callee: expr(callee),
                args: append(&mut pools.links, args.into_iter().map(expr)),
                type_args: type_args.map(|args| {
                    append_extra(
                        &mut pools.extra,
                        |p| &mut p.call_types,
                        args.into_iter().map(ty),
                    )
                }),
            },
            LoweredExpr::Field { receiver, name } => Expr::Field {
                receiver: expr(receiver),
                name: names.intern(name),
            },
            LoweredExpr::Index { receiver, index } => Expr::Index {
                receiver: expr(receiver),
                index: expr(index),
            },
            LoweredExpr::If {
                condition,
                then_branch,
                else_branch,
            } => Expr::If {
                condition: map_condition(condition),
                then_branch: slot!(then_branch, blocks),
                else_branch: else_branch.map(expr),
            },
            LoweredExpr::Match { scrutinee, arms } => Expr::Match {
                scrutinee: expr(scrutinee),
                arms: append_extra(
                    &mut pools.extra,
                    |p| &mut p.arms,
                    arms.into_iter().map(|arm| StoredMatchArm {
                        pattern: slot!(arm.pattern, patterns),
                        guard: arm.guard.map(expr),
                        expr: expr(arm.expr),
                    }),
                ),
            },
            LoweredExpr::Return(value) => Expr::Return(value.map(expr)),
            LoweredExpr::Break(value) => Expr::Break(value.map(expr)),
            LoweredExpr::Continue => Expr::Continue,
            LoweredExpr::While { condition, body } => Expr::While {
                condition: map_condition(condition),
                body: slot!(body, blocks),
            },
            LoweredExpr::For {
                pattern,
                iterable,
                body,
            } => Expr::For {
                pattern: slot!(pattern, patterns),
                iterable: expr(iterable),
                body: slot!(body, blocks),
            },
            LoweredExpr::Loop { body } => Expr::Loop {
                body: slot!(body, blocks),
            },
            LoweredExpr::Closure {
                is_async,
                params,
                body,
            } => Expr::Closure {
                is_async,
                params: append_extra(
                    &mut pools.extra,
                    |p| &mut p.params,
                    params.into_iter().map(|param| StoredClosureParam {
                        local: slot!(param.local, locals),
                        ty: param.ty.map(ty),
                    }),
                ),
                body: expr(body),
            },
            LoweredExpr::AsyncBlock { body } => Expr::AsyncBlock { body: expr(body) },
            LoweredExpr::StructInit { path, fields, base } => Expr::StructInit {
                path: encode_path(path, ty, names),
                fields: append_extra(
                    &mut pools.extra,
                    |p| &mut p.fields,
                    fields.into_iter().map(|field| StoredFieldInit {
                        value: expr(field.value),
                        name: names.intern(field.name),
                    }),
                ),
                base: base.map(expr),
            },
            LoweredExpr::Tuple(elements) => {
                Expr::Tuple(append(&mut pools.links, elements.into_iter().map(expr)))
            }
            LoweredExpr::Array {
                elements,
                element_type,
            } => Expr::Array {
                elements: append(&mut pools.links, elements.into_iter().map(expr)),
                element_type,
            },
            LoweredExpr::Collection {
                target,
                form,
                operands,
            } => Expr::Collection {
                target: ty(target),
                form,
                operands: append(&mut pools.links, operands.into_iter().map(expr)),
            },
            LoweredExpr::ArrayRepeat { value, count } => Expr::ArrayRepeat {
                value: expr(value),
                count: expr(count),
            },
            LoweredExpr::Block(body) => Expr::Block(slot!(body, blocks)),
        }
    }
}

impl Body {
    pub(in crate::hir::nodes) fn expr(&self, id: ExprId) -> Option<ExprView<'_>> {
        let row = self.exprs.get(id.index())?;
        Some(self.expr_pools.view(id, row, &self.names))
    }
}

fn append<T>(pool: &mut Vec<T>, values: impl ExactSizeIterator<Item = T>) -> IdRange<T> {
    let range = IdRange::new(pool.len(), values.len());
    pool.extend(values);
    range
}

fn append_extra<T>(
    extra: &mut Option<Box<ExtraExprPoolsBuilder>>,
    pool: impl FnOnce(&mut ExtraExprPoolsBuilder) -> &mut Vec<T>,
    values: impl ExactSizeIterator<Item = T>,
) -> IdRange<T> {
    if values.len() == 0 {
        return IdRange::default();
    }
    append(pool(extra.get_or_insert_with(Box::default)), values)
}

fn encode_path(
    path: LoweredExprPath<'_>,
    ty: impl Fn(TypeRefId) -> LocalSlot<TypeRefId>,
    names: &mut NameStorage,
) -> StoredExprPath {
    match path {
        LoweredExprPath::Absolute(path) => StoredExprPath::Absolute(names.store_path(path)),
        LoweredExprPath::Plain(path) => StoredExprPath::Plain(names.store_path(path)),
        LoweredExprPath::Applied {
            application,
            member,
        } => StoredExprPath::Applied {
            application: ty(application),
            member: member.map(|name| names.intern(name)),
        },
        LoweredExprPath::Qualified {
            projection,
            constructor_application,
        } => StoredExprPath::Qualified {
            projection: ty(projection),
            constructor_application: constructor_application.map(ty),
        },
    }
}
