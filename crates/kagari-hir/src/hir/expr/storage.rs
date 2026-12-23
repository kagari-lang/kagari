//! Compact body-relative expression rows and their flat payload pools.

use crate::hir::{
    expr::{
        CallTypeArgs, ClosureParam, ClosureParams, CollectionForm, Condition, ExprKind, ExprList,
        ExprPath, ExprView, FieldInit, FieldInits, MatchArm, MatchArms,
        literal::Literal,
        ops::{BinaryOp, PrefixOp},
    },
    ids::{BlockId, ExprId, LocalId, PatternId, TypeRefId},
    path::{NameStorage, Symbol},
    stmt::{IdRange, LocalExprSlot, LocalSlot},
};
use kagari_types::scalar::BuiltinType;

type PatternSlot = LocalSlot<PatternId>;
type TypeSlot = LocalSlot<TypeRefId>;
type BlockSlot = LocalSlot<BlockId>;

#[derive(Debug, Clone, Copy)]
pub(in crate::hir) struct StoredCondition {
    pub(in crate::hir) pattern: Option<PatternSlot>,
    pub(in crate::hir) value: LocalExprSlot,
}

expression_kind! {
    pub(in crate::hir) enum Expr {
        LocalExprSlot, TypeSlot, BlockSlot, IdRange<LocalExprSlot>, IdRange<TypeSlot>,
        Symbol, Literal, StoredExprPath, PatternSlot, StoredCondition, IdRange<StoredMatchArm>,
        IdRange<StoredFieldInit>, IdRange<StoredClosureParam>
    }
}

const _: () = assert!(size_of::<Expr>() <= 40);
const _: () = assert!(size_of::<IdRange<LocalExprSlot>>() == 8);
const _: () = assert!(size_of::<StoredMatchArm>() == 12);
const _: () = assert!(size_of::<StoredFieldInit>() == 8);
const _: () = assert!(size_of::<StoredClosureParam>() == 8);

#[derive(Debug, Clone, Copy)]
pub(in crate::hir) enum StoredExprPath {
    Plain(IdRange<Symbol>),
    Absolute(IdRange<Symbol>),
    Applied {
        application: TypeSlot,
        member: Option<Symbol>,
    },
    Qualified {
        projection: TypeSlot,
        constructor_application: Option<TypeSlot>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(in crate::hir) struct StoredMatchArm {
    pub(in crate::hir) pattern: PatternSlot,
    pub(in crate::hir) guard: Option<LocalExprSlot>,
    pub(in crate::hir) expr: LocalExprSlot,
}

impl StoredMatchArm {
    pub(super) fn view(self, owner: ExprId) -> MatchArm {
        MatchArm {
            pattern: PatternId::new(owner.arena(), owner.owner(), self.pattern.index()),
            guard: self.guard.map(|slot| qualify_expr(owner, slot)),
            expr: qualify_expr(owner, self.expr),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::hir) struct StoredFieldInit {
    pub(in crate::hir) name: Symbol,
    pub(in crate::hir) value: LocalExprSlot,
}

impl StoredFieldInit {
    pub(super) fn view(self, owner: ExprId, names: &NameStorage) -> FieldInit<&str> {
        FieldInit {
            name: names.resolve(self.name),
            value: qualify_expr(owner, self.value),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::hir) struct StoredClosureParam {
    pub(in crate::hir) local: LocalSlot<LocalId>,
    pub(in crate::hir) ty: Option<TypeSlot>,
}

impl StoredClosureParam {
    pub(super) fn view(self, owner: ExprId) -> ClosureParam {
        ClosureParam {
            local: LocalId::new(owner.arena(), owner.owner(), self.local.index()),
            ty: self.ty.map(|slot| qualify_type(owner, slot)),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(in crate::hir) struct ExprPools {
    pub(in crate::hir) links: Box<[LocalExprSlot]>,
    pub(in crate::hir) extra: Option<Box<ExtraExprPools>>,
}

#[derive(Debug, Clone, Default)]
pub(in crate::hir) struct ExtraExprPools {
    pub(in crate::hir) call_types: Box<[TypeSlot]>,
    pub(in crate::hir) arms: Box<[StoredMatchArm]>,
    pub(in crate::hir) fields: Box<[StoredFieldInit]>,
    pub(in crate::hir) params: Box<[StoredClosureParam]>,
}

fn qualify_expr(owner: ExprId, slot: LocalExprSlot) -> ExprId {
    ExprId::new(owner.arena(), owner.owner(), slot.index())
}

fn qualify_type(owner: ExprId, slot: TypeSlot) -> TypeRefId {
    TypeRefId::new(owner.arena(), owner.owner(), slot.index())
}

fn slice<T>(range: IdRange<T>, pool: &[T]) -> &[T] {
    range.get(pool).expect("invalid HIR expression pool range")
}

impl ExprPools {
    fn path(id: ExprId, path: StoredExprPath, names: &NameStorage) -> ExprPath<'_> {
        match path {
            StoredExprPath::Absolute(segments) => ExprPath::Absolute(names.path(segments)),
            StoredExprPath::Plain(segments) => ExprPath::Plain(names.path(segments)),
            StoredExprPath::Applied {
                application,
                member,
            } => ExprPath::Applied {
                application: qualify_type(id, application),
                member: member.map(|name| names.resolve(name)),
            },
            StoredExprPath::Qualified {
                projection,
                constructor_application,
            } => ExprPath::Qualified {
                projection: qualify_type(id, projection),
                constructor_application: constructor_application.map(|slot| qualify_type(id, slot)),
            },
        }
    }

    fn extra_slice<T>(
        &self,
        range: IdRange<T>,
        pool: impl FnOnce(&ExtraExprPools) -> &[T],
    ) -> &[T] {
        slice(range, self.extra.as_deref().map_or(&[], pool))
    }

    pub(in crate::hir) fn view<'a>(
        &'a self,
        id: ExprId,
        row: &'a Expr,
        names: &'a NameStorage,
    ) -> ExprView<'a> {
        let expr = |slot| qualify_expr(id, slot);
        let ty = |slot| qualify_type(id, slot);
        let block = |slot: BlockSlot| BlockId::new(id.arena(), id.owner(), slot.index());
        let links = |range| ExprList::new(id, slice(range, &self.links));
        let path = |path| Self::path(id, path, names);
        let map_condition = |condition: StoredCondition| match condition.pattern {
            Some(pattern) => Condition::Binding {
                pattern: PatternId::new(id.arena(), id.owner(), pattern.index()),
                initializer: expr(condition.value),
            },
            None => Condition::Expr(expr(condition.value)),
        };
        let kind = match *row {
            Expr::Missing => ExprKind::Missing,
            Expr::Cast {
                expr: value,
                target,
            } => ExprKind::Cast {
                expr: expr(value),
                target: ty(target),
            },
            Expr::InterpolatedString(parts) => ExprKind::InterpolatedString(links(parts)),
            Expr::FormatPart { expr: value, debug } => ExprKind::FormatPart {
                expr: expr(value),
                debug,
            },
            Expr::Name { path: written } => ExprKind::Name {
                path: path(written),
            },
            Expr::Literal(ref literal) => ExprKind::Literal(literal),
            Expr::Await { expr: value } => ExprKind::Await { expr: expr(value) },
            Expr::Propagate { expr: value } => ExprKind::Propagate { expr: expr(value) },
            Expr::Prefix { op, expr: value } => ExprKind::Prefix {
                op,
                expr: expr(value),
            },
            Expr::Binary { lhs, op, rhs } => ExprKind::Binary {
                lhs: expr(lhs),
                op,
                rhs: expr(rhs),
            },
            Expr::Range {
                start,
                end,
                inclusive,
            } => ExprKind::Range {
                start: start.map(expr),
                end: end.map(expr),
                inclusive,
            },
            Expr::Call {
                callee,
                args,
                type_args,
            } => ExprKind::Call {
                callee: expr(callee),
                args: links(args),
                type_args: type_args
                    .map(|range| CallTypeArgs::new(id, self.extra_slice(range, |p| &p.call_types))),
            },
            Expr::Field { receiver, name } => ExprKind::Field {
                receiver: expr(receiver),
                name: names.resolve(name),
            },
            Expr::Index { receiver, index } => ExprKind::Index {
                receiver: expr(receiver),
                index: expr(index),
            },
            Expr::If {
                condition,
                then_branch,
                else_branch,
            } => ExprKind::If {
                condition: map_condition(condition),
                then_branch: block(then_branch),
                else_branch: else_branch.map(expr),
            },
            Expr::Match { scrutinee, arms } => ExprKind::Match {
                scrutinee: expr(scrutinee),
                arms: MatchArms::new(id, self.extra_slice(arms, |p| &p.arms)),
            },
            Expr::Return(value) => ExprKind::Return(value.map(expr)),
            Expr::Break(value) => ExprKind::Break(value.map(expr)),
            Expr::Continue => ExprKind::Continue,
            Expr::While { condition, body } => ExprKind::While {
                condition: map_condition(condition),
                body: block(body),
            },
            Expr::For {
                pattern,
                iterable,
                body,
            } => ExprKind::For {
                pattern: PatternId::new(id.arena(), id.owner(), pattern.index()),
                iterable: expr(iterable),
                body: block(body),
            },
            Expr::Loop { body } => ExprKind::Loop { body: block(body) },
            Expr::Closure {
                is_async,
                params,
                body,
            } => ExprKind::Closure {
                is_async,
                params: ClosureParams::new(id, self.extra_slice(params, |p| &p.params)),
                body: expr(body),
            },
            Expr::AsyncBlock { body } => ExprKind::AsyncBlock { body: expr(body) },
            Expr::StructInit {
                path: written,
                fields,
                base,
            } => ExprKind::StructInit {
                path: path(written),
                fields: FieldInits::new(id, self.extra_slice(fields, |p| &p.fields), names),
                base: base.map(expr),
            },
            Expr::Tuple(elements) => ExprKind::Tuple(links(elements)),
            Expr::Array {
                elements,
                element_type,
            } => ExprKind::Array {
                elements: links(elements),
                element_type,
            },
            Expr::Collection {
                target,
                form,
                operands,
            } => ExprKind::Collection {
                target: qualify_type(id, target),
                form,
                operands: links(operands),
            },
            Expr::ArrayRepeat { value, count } => ExprKind::ArrayRepeat {
                value: expr(value),
                count: expr(count),
            },
            Expr::Block(body) => ExprKind::Block(block(body)),
        };
        ExprView { kind }
    }
}
