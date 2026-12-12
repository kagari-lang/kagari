//! Blocks and statements: separate statement sequences, value tails and mutation places.

use std::{marker::PhantomData, num::NonZeroU32};

use crate::hir::{
    expr::{Condition, ops::BinaryOp},
    ids::{BlockId, ExprId, FunctionId, PatternId, PlaceId, StaticId, StmtId, TypeRefId},
    writeability::Writeability,
};

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct BlockData {
    pub(super) statements: IdRange<LocalStmtSlot>,
    pub(super) tail_expr: Option<LocalExprSlot>,
}

#[derive(Debug)]
pub(super) struct IdRange<T> {
    start: u32,
    len: u32,
    marker: PhantomData<fn() -> T>,
}

impl<T> Copy for IdRange<T> {}

impl<T> Clone for IdRange<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Default for IdRange<T> {
    fn default() -> Self {
        Self::new(0, 0)
    }
}

impl<T> IdRange<T> {
    pub(super) fn new(start: usize, len: usize) -> Self {
        let start = u32::try_from(start).expect("HIR list pool capacity exhausted");
        let len = u32::try_from(len).expect("HIR list pool capacity exhausted");
        assert!(
            start.checked_add(len).is_some(),
            "HIR list pool capacity exhausted"
        );
        Self {
            start,
            len,
            marker: PhantomData,
        }
    }

    pub(super) fn get(self, pool: &[T]) -> Option<&[T]> {
        pool.get(self.start as usize..(self.start + self.len) as usize)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LocalStmtSlot(u32);

impl LocalStmtSlot {
    pub(super) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("HIR statement slot capacity exhausted"))
    }

    pub(super) fn index(self) -> usize {
        self.0 as usize
    }
}

/// Typed body-relative index, with a niche for optional edges.
#[repr(transparent)]
#[derive(Debug, Clone, Copy)]
pub(super) struct LocalSlot<T> {
    encoded: NonZeroU32,
    marker: PhantomData<fn() -> T>,
}

impl<T> LocalSlot<T> {
    pub(super) fn new(index: usize) -> Self {
        let encoded = u32::try_from(index)
            .ok()
            .and_then(|index| index.checked_add(1))
            .and_then(NonZeroU32::new)
            .expect("HIR body slot capacity exhausted");
        Self {
            encoded,
            marker: PhantomData,
        }
    }

    pub(super) fn index(self) -> usize {
        (self.encoded.get() - 1) as usize
    }
}

pub(super) type LocalExprSlot = LocalSlot<ExprId>;
pub(super) type LocalFunctionSlot = LocalSlot<FunctionId>;
pub(super) type LocalStaticSlot = LocalSlot<StaticId>;
type LocalPatternSlot = LocalSlot<PatternId>;
type LocalTypeSlot = LocalSlot<TypeRefId>;
type LocalBlockSlot = LocalSlot<BlockId>;
type LocalPlaceSlot = LocalSlot<PlaceId>;

const _: () = assert!(size_of::<IdRange<LocalStmtSlot>>() == 8);
const _: () = assert!(size_of::<LocalStmtSlot>() == 4);
const _: () = assert!(size_of::<Option<LocalExprSlot>>() == 4);
const _: () = assert!(size_of::<BlockData>() == 12);

/// A block's ordered statement links and optional final value expression.
///
/// ```text
/// { val y: i32 = x + 1; y }
/// BlockView: statements() yields s; tail_expr() returns Some(e)
/// s -> HirNodes.stmt -> StmtView { kind: Binding { pattern: p, writeability: Val,
///      ty: Some(t), initializer: sum, else_block: None } }
/// p -> HirNodes.pattern -> Name { name: "y", local: l }
/// t -> HirNodes.type_ref -> Named("i32")
/// sum -> HirNodes.expr -> Binary { lhs: x_expr, op: Add, rhs: one }
/// e -> HirNodes.expr -> Name { path: Plain(["y"]) }
/// ```
///
/// A tail has no terminating semicolon and is excluded from `statements()`.
/// `{ y; }` instead has one Expr statement and no tail; `{}` has neither.
/// A view borrows the owning body's compact statement slots and returns qualified
/// IDs for that body. Use [`HirNodes::block_span`](crate::hir::nodes::HirNodes::block_span)
/// for the source range.
#[derive(Debug, Clone, Copy)]
pub struct BlockView<'a> {
    id: BlockId,
    statements: &'a [LocalStmtSlot],
    tail_expr: Option<LocalExprSlot>,
}

impl<'a> BlockView<'a> {
    pub(super) fn new(id: BlockId, data: BlockData, pool: &'a [LocalStmtSlot]) -> Option<Self> {
        Some(Self {
            id,
            statements: data.statements.get(pool)?,
            tail_expr: data.tail_expr,
        })
    }

    /// Visits this body's qualified statement IDs in source order, excluding the tail.
    pub fn statements(self) -> impl ExactSizeIterator<Item = StmtId> + DoubleEndedIterator + 'a {
        self.statements
            .iter()
            .map(move |slot| StmtId::new(self.id.arena(), self.id.owner(), slot.index()))
    }

    /// Returns the qualified ID of the final expression, if present.
    pub fn tail_expr(self) -> Option<ExprId> {
        self.tail_expr
            .map(|slot| ExprId::new(self.id.arena(), self.id.owner(), slot.index()))
    }
}

/// A decoded statement with qualified child links, returned by value.
///
/// Use [`HirNodes::stmt_span`](crate::hir::nodes::HirNodes::stmt_span) for its
/// source range and [`StmtKind`] for the source-to-payload forms. A local function
/// slot resolves through its parent body's link table to the module's `FunctionId`.
#[derive(Debug, Clone)]
pub struct StmtView {
    /// Control-flow, binding, assignment or discarded-expression form.
    pub kind: StmtKind,
}

// Keep the stored and public statement forms in sync; only the links differ.
macro_rules! statement_kind {
    ($(#[$meta:meta])* $vis:vis enum $name:ident {
        $function:ty, $static_id:ty, $pattern:ty, $ty:ty, $expr:ty, $block:ty, $place:ty, $condition:ty
    }) => {
        $(#[$meta])*
        #[derive(Debug, Clone)]
        $vis enum $name {
            /// `fn inner() {}` links a separately owned callable; it executes no statement.
            Function($function),
            /// `static var n: i32 = 0;` links an independent lazy initializer.
            Static($static_id),
            /// A `val` or `var` local binding, such as `val y = x + 1;`.
            Binding {
                /// Pattern containing the declaration's local binding identities.
                pattern: $pattern,
                /// Whether the binding permits reassignment.
                writeability: Writeability,
                /// Whole-value type annotation, or `None` when inference is requested.
                ty: Option<$ty>,
                /// Initializer expression; missing syntax points to `ExprKind::Missing`.
                initializer: $expr,
                /// `else { ... }` runs only on pattern failure, before any leaves are bound.
                else_block: Option<$block>,
            },
            /// An assignment such as `a[i] += value`, retaining a place rather than a read expression.
            Assign {
                /// Writable-path syntax, resolved and checked later.
                target: $place,
                /// Compound operator, or `None` for plain `=`.
                op: Option<BinaryOp>,
                /// Right-hand value expression.
                value: $expr,
            },
            /// A `return` with an optional value.
            Return {
                /// Returned value, or `None` for bare `return`.
                expr: Option<$expr>,
            },
            /// A `while` with an ordinary or pattern-binding condition.
            While {
                /// Condition evaluated before each iteration.
                condition: $condition,
                /// Loop body block.
                body: $block,
            },
            /// A statement-position unconditional `loop`.
            Loop {
                /// Loop body block; value-position loops also have an expression form.
                body: $block,
            },
            /// A `for pattern in iterable` loop before iterable protocol selection.
            For {
                /// Pattern introducing iteration bindings.
                pattern: $pattern,
                /// Source iterable expression; selected protocol facts belong to type checking.
                iterable: $expr,
                /// Block run for each matched element.
                body: $block,
            },
            /// A bare `break`; loop validity is checked later.
            Break,
            /// A `break value` carrying the result expression for a value-producing loop.
            BreakValue($expr),
            /// A `continue` to the enclosing loop.
            Continue,
            /// An expression used as a statement rather than the block tail.
            Expr($expr),
        }
    };
}

statement_kind! {
/// Statement syntax with explicit expression, place, block and binding links.
///
/// Symbolic IDs refer to the matching body table, except the module-scoped function ID.
///
/// | Source fragment | Kind |
/// | --- | --- |
/// | `val n: i32 = 1;` | `Binding { pattern: name_pattern, writeability: Val, ty: Some(i32_type), initializer: one, else_block: None }` |
/// | `val (x, _) = pair;` | `Binding { pattern: tuple_pattern, writeability: Val, ty: None, initializer: pair_expr, else_block: None }` |
/// | `var n = 1;` | Same Binding, with `Var` and `ty: None` (inference) |
/// | `items[i] += step();` | `Assign { target: indexed_place, op: Some(Add), value: call }` |
/// | `n = 2;` | `Assign { target: name_place, op: None, value: two }` |
/// | `return n;` / `return;` | `Return { expr: Some(n_expr) }` / `Return { expr: None }` |
/// | `while ready { work(); }` | `While { condition: Condition::Expr(ready_expr), body: block }` |
/// | `loop { work(); }` in statement position | `Loop { body: block }` |
/// | `for (x, y) in pairs { work(x); }` | `For { pattern: tuple_pattern, iterable: pairs_expr, body: block }` |
/// | `break;` / `break n;` / `continue;` | `Break` / `BreakValue(n_expr)` / `Continue` |
/// | `work();` | `Expr(call)`; the Call itself lives in HirNodes.exprs |
/// | `fn inner() {}` | `Function(f)`; f indexes Module.functions with a separate body owner |
///
/// Binding names and allocated local IDs live in the pattern's Name leaves;
/// wildcard leaves allocate no local. The annotation describes the whole value,
/// and outer writeability applies to every canonical leaf. Missing initializers
/// recover as ExprKind::Missing, not uninitialized declarations. Mutation
/// targets enter HirNodes.places, retaining the writable path once rather than
/// desugaring `+=` to a duplicated target read. HirNodes.patterns owns declaration/for
/// patterns, and HirNodes.blocks owns loop blocks. Binding while conditions use Condition::Binding.
///
/// `if ...` and bare blocks in statement position are Expr statements wrapping
/// ExprKind::If/Block; there are no separate If/Block statement variants. A final
/// value-position loop uses ExprKind::Loop. Lowering records syntax; checking
/// validates writes, conditions, iteration and loop-control scope. Function
/// statements link separately checked bodies and emit no runtime instruction.
pub enum StmtKind { FunctionId, StaticId, PatternId, TypeRefId, ExprId, BlockId, PlaceId, Condition }
}

statement_kind! {
    #[derive(Copy)]
    pub(super) enum StoredStmtKind {
        LocalFunctionSlot, LocalStaticSlot, LocalPatternSlot, LocalTypeSlot, LocalExprSlot,
        LocalBlockSlot, LocalPlaceSlot, StoredCondition
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct StoredCondition {
    pub(super) pattern: Option<LocalPatternSlot>,
    pub(super) value: LocalExprSlot,
}

const _: () = assert!(size_of::<StoredStmtKind>() <= 32);
const _: () = assert!(!std::mem::needs_drop::<StmtKind>());

impl StoredStmtKind {
    pub(super) fn view(
        &self,
        id: StmtId,
        function: impl FnOnce(LocalFunctionSlot) -> FunctionId,
        static_id: impl FnOnce(LocalStaticSlot) -> StaticId,
    ) -> StmtView {
        let (arena, owner) = (id.arena(), id.owner());
        let expr = |slot: LocalExprSlot| ExprId::new(arena, owner, slot.index());
        let pattern_id = |slot: LocalPatternSlot| PatternId::new(arena, owner, slot.index());
        let block = |slot: LocalBlockSlot| BlockId::new(arena, owner, slot.index());
        let kind = match *self {
            Self::Function(slot) => StmtKind::Function(function(slot)),
            Self::Static(slot) => StmtKind::Static(static_id(slot)),
            Self::Binding {
                pattern,
                writeability,
                ty,
                initializer,
                else_block,
            } => StmtKind::Binding {
                pattern: pattern_id(pattern),
                writeability,
                ty: ty.map(|slot| TypeRefId::new(arena, owner, slot.index())),
                initializer: expr(initializer),
                else_block: else_block.map(block),
            },
            Self::Assign { target, op, value } => StmtKind::Assign {
                target: PlaceId::new(arena, owner, target.index()),
                op,
                value: expr(value),
            },
            Self::Return { expr: value } => StmtKind::Return {
                expr: value.map(expr),
            },
            Self::While {
                condition: StoredCondition { pattern, value },
                body,
            } => StmtKind::While {
                condition: match pattern {
                    Some(pattern) => Condition::Binding {
                        pattern: pattern_id(pattern),
                        initializer: expr(value),
                    },
                    None => Condition::Expr(expr(value)),
                },
                body: block(body),
            },
            Self::Loop { body } => StmtKind::Loop { body: block(body) },
            Self::For {
                pattern,
                iterable,
                body,
            } => StmtKind::For {
                pattern: pattern_id(pattern),
                iterable: expr(iterable),
                body: block(body),
            },
            Self::Break => StmtKind::Break,
            Self::BreakValue(value) => StmtKind::BreakValue(expr(value)),
            Self::Continue => StmtKind::Continue,
            Self::Expr(value) => StmtKind::Expr(expr(value)),
        };
        StmtView { kind }
    }
}
