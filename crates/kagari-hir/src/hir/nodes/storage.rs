//! Body construction and frozen, owner-independent node payloads.

mod expr;
mod fingerprint;
pub(super) mod ty;

use std::{num::NonZeroU32, sync::Arc};

use smallvec::SmallVec;

use crate::hir::{
    expr::{
        Condition,
        storage::{Expr, ExprPools},
    },
    ids::{
        BlockId, BodyOwner, ExprId, HirOwner, LocalId, LoweringId, PatternId, PlaceId, StmtId,
        TypeRefId,
    },
    nodes::{
        BodyRoot,
        sources::BodySourceMap,
        storage::{
            expr::ExprPoolsBuilder,
            ty::{TypeBuilder, TypeStorage, checked_slot as checked_type_slot},
        },
    },
    path::{NameStorage, Symbol},
    pattern::{
        LoweredPattern, LoweredPatternBound, LoweredPositionalPatterns, Pattern, PatternBound,
        PatternFields, PatternKind, PatternList, PatternLiteral, PatternLiteralSlot, PatternView,
        PositionalPatterns, StoredPatternBound, StoredPatternField, StoredPositionalPatterns,
    },
    place::{LoweredPlace, Place, PlaceKind, PlaceView},
    stmt::{
        BlockData, BlockView, IdRange, LocalExprSlot, LocalFunctionSlot, LocalSlot,
        LocalStaticSlot, LocalStmtSlot, StmtKind, StoredCondition, StoredStmtKind,
    },
    ty::{LoweredType, TypeSlot},
};
use kagari_base::span::Span;

/// Span-free body payload. All links, including the root, are body-local slots.
#[derive(Debug)]
pub(super) struct Body {
    pub(super) root: LocalRoot,
    blocks: Box<[BlockData]>,
    block_statements: Box<[LocalStmtSlot]>,
    pub(super) stmts: Box<[StoredStmtKind]>,
    pub(super) exprs: Box<[Expr]>,
    expr_pools: ExprPools,
    pub(super) places: Box<[Place]>,
    pub(super) patterns: Box<[Pattern]>,
    pattern_place_pools: Option<Box<PatternPlacePools>>,
    pub(super) types: Option<Box<TypeStorage>>,
    pub(super) locals: Box<[Symbol]>,
    pub(super) names: NameStorage,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum LocalRoot {
    Block(LocalSlot<BlockId>),
    Expr(LocalExprSlot),
}

impl LocalRoot {
    pub(super) fn qualify(self, arena: LoweringId, owner: BodyOwner) -> BodyRoot {
        let owner = HirOwner::Body(owner);
        match self {
            Self::Block(slot) => BodyRoot::Block(BlockId::new(arena, owner, slot.index())),
            Self::Expr(slot) => BodyRoot::Expr(ExprId::new(arena, owner, slot.index())),
        }
    }
}

/// Temporary storage for one executable owner. Nested named functions use their
/// own builder; closures use the same builder as their enclosing expression.
#[derive(Debug)]
pub(crate) struct BodyBuilder {
    arena: LoweringId,
    owner: HirOwner,
    blocks: Rows<BlockData>,
    block_statements: Vec<LocalStmtSlot>,
    stmts: Rows<StoredStmtKind>,
    exprs: Rows<Expr>,
    expr_pools: ExprPoolsBuilder,
    places: Rows<Place>,
    patterns: Rows<Pattern>,
    pattern_place_pools: Option<Box<PatternPlacePoolsBuilder>>,
    types: Option<Box<TypeBuilder>>,
    locals: Rows<Symbol>,
    names: NameStorage,
}

impl BodyBuilder {
    pub(crate) fn new(arena: LoweringId, owner: BodyOwner) -> Self {
        Self {
            arena,
            owner: HirOwner::Body(owner),
            blocks: Rows::default(),
            block_statements: Vec::new(),
            stmts: Rows::default(),
            exprs: Rows::default(),
            expr_pools: ExprPoolsBuilder::default(),
            places: Rows::default(),
            patterns: Rows::default(),
            pattern_place_pools: None,
            types: None,
            locals: Rows::default(),
            names: NameStorage::default(),
        }
    }

    pub(super) fn owner(&self) -> BodyOwner {
        let HirOwner::Body(owner) = self.owner else {
            unreachable!("body builder has an executable owner")
        };
        owner
    }

    pub(super) fn arena(&self) -> LoweringId {
        self.arena
    }

    pub(super) fn freeze(mut self, root: BodyRoot) -> (Arc<Body>, Arc<BodySourceMap>) {
        let root = match (self.owner(), root) {
            (BodyOwner::Function(_), BodyRoot::Block(id)) => {
                self.check_block(id);
                LocalRoot::Block(LocalSlot::new(id.index()))
            }
            (BodyOwner::Const(_) | BodyOwner::Static(_), BodyRoot::Expr(id)) => {
                assert!(
                    id.arena() == self.arena
                        && id.owner() == self.owner
                        && id.index() < self.exprs.nodes().len(),
                    "foreign or invalid HIR body root"
                );
                LocalRoot::Expr(LocalSlot::new(id.index()))
            }
            _ => panic!("HIR body root kind does not match its owner"),
        };
        self.names.finish();
        let (blocks, block_spans) = self.blocks.freeze();
        let (stmts, stmt_spans) = self.stmts.freeze();
        let (exprs, expr_spans) = self.exprs.freeze();
        let (places, place_spans) = self.places.freeze();
        let (patterns, pattern_spans) = self.patterns.freeze();
        let (locals, local_spans) = self.locals.freeze();
        let (types, type_spans) = self.types.map_or_else(
            || (None, SpanRows::new()),
            |types| {
                let (types, spans) = types.freeze();
                (Some(Box::new(types)), spans)
            },
        );
        let body = Arc::new(Body {
            root,
            blocks,
            block_statements: self.block_statements.into_boxed_slice(),
            stmts,
            exprs,
            expr_pools: self.expr_pools.freeze(),
            places,
            patterns,
            pattern_place_pools: self.pattern_place_pools.map(|pools| {
                Box::new(PatternPlacePools {
                    children: pools.children.into_boxed_slice(),
                    fields: pools.fields.into_boxed_slice(),
                    literals: pools.literals.into_boxed_slice(),
                })
            }),
            types,
            locals,
            names: self.names,
        });
        let sources = Arc::new(BodySourceMap::new([
            &expr_spans,
            &stmt_spans,
            &block_spans,
            &place_spans,
            &pattern_spans,
            &type_spans,
            &local_spans,
        ]));
        (body, sources)
    }

    fn type_slot(&self, arena: LoweringId, owner: HirOwner, id: TypeRefId) -> TypeSlot {
        let len = self.types.as_deref().map_or(0, TypeBuilder::len);
        checked_type_slot(arena, owner, len, id)
    }

    pub(crate) fn reserve_block(&mut self, span: Span) -> BlockId {
        BlockId::new(
            self.arena,
            self.owner,
            self.blocks.push(BlockData::default(), span),
        )
    }

    pub(super) fn check_block(&self, id: BlockId) {
        assert!(
            id.arena() == self.arena
                && id.owner() == self.owner
                && id.index() < self.blocks.nodes().len(),
            "foreign or invalid HIR block"
        );
    }

    pub(crate) fn alloc_stmt(&mut self, span: Span, kind: StmtKind) -> StmtId {
        let node = self.encode_stmt(self.arena, self.owner, kind);
        StmtId::new(self.arena, self.owner, self.stmts.push(node, span))
    }

    pub(super) fn alloc_local_function_stmt(
        &mut self,
        span: Span,
        slot: LocalFunctionSlot,
    ) -> StmtId {
        StmtId::new(
            self.arena,
            self.owner,
            self.stmts.push(StoredStmtKind::Function(slot), span),
        )
    }

    pub(super) fn alloc_local_static_stmt(&mut self, span: Span, slot: LocalStaticSlot) -> StmtId {
        StmtId::new(
            self.arena,
            self.owner,
            self.stmts.push(StoredStmtKind::Static(slot), span),
        )
    }

    pub(crate) fn alloc_local(&mut self, span: Span, name: String) -> LocalId {
        let name = self.names.intern(name);
        LocalId::new(self.arena, self.owner, self.locals.push(name, span))
    }

    pub(crate) fn alloc_type_ref(&mut self, span: Span, input: LoweredType<'_>) -> TypeRefId {
        self.types.get_or_insert_with(Box::default).alloc(
            self.arena,
            self.owner,
            span,
            input,
            &mut self.names,
        )
    }

    fn encode_stmt(&self, arena: LoweringId, owner: HirOwner, kind: StmtKind) -> StoredStmtKind {
        macro_rules! slot {
            ($id:expr, $rows:ident) => {{
                let id = $id;
                assert!(
                    id.arena() == arena
                        && id.owner() == owner
                        && id.index() < self.$rows.nodes().len(),
                    concat!(
                        "foreign or invalid HIR statement child: ",
                        stringify!($rows)
                    ),
                );
                LocalSlot::new(id.index())
            }};
        }

        match kind {
            StmtKind::Function(_) | StmtKind::Static(_) => {
                unreachable!("local declarations require a parent link")
            }
            StmtKind::Binding {
                pattern,
                writeability,
                ty,
                initializer,
                else_block,
            } => StoredStmtKind::Binding {
                pattern: slot!(pattern, patterns),
                writeability,
                ty: ty.map(|ty| self.type_slot(arena, owner, ty)),
                initializer: slot!(initializer, exprs),
                else_block: else_block.map(|block| slot!(block, blocks)),
            },
            StmtKind::Assign { target, op, value } => StoredStmtKind::Assign {
                target: slot!(target, places),
                op,
                value: slot!(value, exprs),
            },
            StmtKind::Return { expr } => StoredStmtKind::Return {
                expr: expr.map(|expr| slot!(expr, exprs)),
            },
            StmtKind::While { condition, body } => {
                let condition = match condition {
                    Condition::Expr(value) => StoredCondition {
                        pattern: None,
                        value: slot!(value, exprs),
                    },
                    Condition::Binding {
                        pattern,
                        initializer,
                    } => StoredCondition {
                        pattern: Some(slot!(pattern, patterns)),
                        value: slot!(initializer, exprs),
                    },
                };
                StoredStmtKind::While {
                    condition,
                    body: slot!(body, blocks),
                }
            }
            StmtKind::Loop { body } => StoredStmtKind::Loop {
                body: slot!(body, blocks),
            },
            StmtKind::For {
                pattern,
                iterable,
                body,
            } => StoredStmtKind::For {
                pattern: slot!(pattern, patterns),
                iterable: slot!(iterable, exprs),
                body: slot!(body, blocks),
            },
            StmtKind::Break => StoredStmtKind::Break,
            StmtKind::BreakValue(value) => StoredStmtKind::BreakValue(slot!(value, exprs)),
            StmtKind::Continue => StoredStmtKind::Continue,
            StmtKind::Expr(value) => StoredStmtKind::Expr(slot!(value, exprs)),
        }
    }

    pub(crate) fn finish_block(
        &mut self,
        id: BlockId,
        statements: &[StmtId],
        tail: Option<ExprId>,
    ) {
        self.check_block(id);
        let block = self.blocks.get_mut(id.index());
        assert!(
            block.statements.is_empty() && block.tail_expr.is_none(),
            "block already has children"
        );
        let tail = tail.map(|expr| {
            assert!(
                expr.arena() == id.arena()
                    && expr.owner() == id.owner()
                    && expr.index() < self.exprs.nodes().len(),
                "foreign or invalid HIR block tail"
            );
            LocalExprSlot::new(expr.index())
        });
        assert!(
            statements.iter().all(|stmt| stmt.arena() == id.arena()
                && stmt.owner() == id.owner()
                && stmt.index() < self.stmts.nodes().len()),
            "foreign or invalid HIR block statement"
        );
        let range = IdRange::new(self.block_statements.len(), statements.len());
        self.block_statements.extend(
            statements
                .iter()
                .map(|stmt| LocalStmtSlot::new(stmt.index())),
        );
        *block = BlockData {
            statements: range,
            tail_expr: tail,
        };
    }
}

#[derive(Debug)]
struct PatternPlacePools {
    children: Box<[LocalSlot<PatternId>]>,
    fields: Box<[StoredPatternField]>,
    literals: Box<[PatternLiteral]>,
}

#[derive(Debug, Default)]
struct PatternPlacePoolsBuilder {
    children: Vec<LocalSlot<PatternId>>,
    fields: Vec<StoredPatternField>,
    literals: Vec<PatternLiteral>,
}

macro_rules! checked_slot {
    ($id:expr, $arena:expr, $owner:expr, $rows:expr) => {{
        let id = $id;
        assert!(
            id.arena() == $arena && id.owner() == $owner && id.index() < $rows.nodes().len(),
            "foreign or invalid HIR pattern/place child",
        );
        LocalSlot::new(id.index())
    }};
}

impl BodyBuilder {
    pub(crate) fn alloc_pattern(&mut self, span: Span, input: LoweredPattern<'_>) -> PatternId {
        let (arena, owner) = (self.arena, self.owner);
        let children = &self.patterns;
        let pattern = |id: PatternId| checked_slot!(id, arena, owner, children);
        let expr = |id: ExprId| checked_slot!(id, arena, owner, self.exprs);
        let pools = &mut self.pattern_place_pools;
        let row = match input {
            LoweredPattern::Wildcard => Pattern::Wildcard,
            LoweredPattern::Name { local } => {
                Pattern::Name(checked_slot!(local, arena, owner, self.locals))
            }
            LoweredPattern::Literal(literal) => Pattern::Literal(store_literal(pools, literal)),
            LoweredPattern::Range {
                start,
                end,
                inclusive,
            } => Pattern::Range {
                start: store_bound(pools, &mut self.names, start, expr),
                end: store_bound(pools, &mut self.names, end, expr),
                inclusive,
            },
            LoweredPattern::Or(children) => Pattern::Or(append_pool(
                pools,
                |p| &mut p.children,
                children.into_iter().map(pattern),
            )),
            LoweredPattern::Tuple(fields) => {
                Pattern::Tuple(store_positional(pools, fields, pattern))
            }
            LoweredPattern::EnumVariant { path, fields } => {
                let fields = store_positional(pools, fields, pattern);
                Pattern::EnumVariant {
                    path: self.names.store_path(path),
                    fields,
                }
            }
            LoweredPattern::Struct {
                path,
                fields,
                has_rest,
            } => {
                let fields = if fields.is_empty() {
                    IdRange::default()
                } else {
                    let pools = pools.get_or_insert_with(Box::default);
                    let range = IdRange::new(pools.fields.len(), fields.len());
                    pools
                        .fields
                        .extend(fields.into_iter().map(|field| StoredPatternField {
                            pattern: pattern(field.pattern),
                            name: self.names.intern(field.name),
                        }));
                    range
                };
                Pattern::Struct {
                    path: self.names.store_path(path),
                    fields,
                    has_rest,
                }
            }
        };
        PatternId::new(arena, owner, self.patterns.push(row, span))
    }

    pub(crate) fn alloc_place(&mut self, span: Span, input: LoweredPlace<'_>) -> PlaceId {
        let (arena, owner) = (self.arena, self.owner);
        let place = |id: PlaceId| checked_slot!(id, arena, owner, self.places);
        let expr = |id: ExprId| checked_slot!(id, arena, owner, self.exprs);
        let row = match input {
            LoweredPlace::Name(path) => Place::Name(self.names.store_path(path)),
            LoweredPlace::Expr(value) => Place::Expr(expr(value)),
            LoweredPlace::Field { base, name } => Place::Field {
                base: place(base),
                name: self.names.intern(name),
            },
            LoweredPlace::Index { base, index } => Place::Index {
                base: place(base),
                index: expr(index),
            },
        };
        PlaceId::new(arena, owner, self.places.push(row, span))
    }
}

impl Body {
    pub(super) fn block(&self, id: BlockId) -> Option<BlockView<'_>> {
        BlockView::new(id, *self.blocks.get(id.index())?, &self.block_statements)
    }

    pub(super) fn blocks(&self) -> impl Iterator<Item = usize> {
        0..self.blocks.len()
    }

    pub(super) fn pattern(&self, id: PatternId) -> Option<PatternView<'_>> {
        let row = self.patterns.get(id.index())?;
        let children = |range| PatternList::new(id, self.pool_slice(range, |p| &p.children));
        let positional = |fields: StoredPositionalPatterns| PositionalPatterns {
            elements: children(fields.elements),
            rest: fields.rest.map(|rest| (rest.get() - 1) as usize),
        };
        let kind = match *row {
            Pattern::Wildcard => PatternKind::Wildcard,
            Pattern::Name(slot) => PatternKind::Name {
                local: LocalId::new(id.arena(), id.owner(), slot.index()),
            },
            Pattern::Literal(slot) => PatternKind::Literal(self.pattern_literal(slot)),
            Pattern::Range {
                start,
                end,
                inclusive,
            } => PatternKind::Range {
                start: self.pattern_bound(id, start),
                end: self.pattern_bound(id, end),
                inclusive,
            },
            Pattern::Or(range) => PatternKind::Or(children(range)),
            Pattern::Tuple(fields) => PatternKind::Tuple(positional(fields)),
            Pattern::EnumVariant { path, fields } => PatternKind::EnumVariant {
                path: self.names.path(path),
                fields: positional(fields),
            },
            Pattern::Struct {
                path,
                fields,
                has_rest,
            } => PatternKind::Struct {
                path: self.names.path(path),
                fields: PatternFields::new(id, self.pool_slice(fields, |p| &p.fields), &self.names),
                has_rest,
            },
        };
        Some(PatternView { kind })
    }

    pub(super) fn place(&self, id: PlaceId) -> Option<PlaceView<'_>> {
        let row = self.places.get(id.index())?;
        let place = |slot: LocalSlot<PlaceId>| PlaceId::new(id.arena(), id.owner(), slot.index());
        let expr = |slot: LocalExprSlot| ExprId::new(id.arena(), id.owner(), slot.index());
        let kind = match *row {
            Place::Name(path) => PlaceKind::Name(self.names.path(path)),
            Place::Expr(value) => PlaceKind::Expr(expr(value)),
            Place::Field { base, name } => PlaceKind::Field {
                base: place(base),
                name: self.names.resolve(name),
            },
            Place::Index { base, index } => PlaceKind::Index {
                base: place(base),
                index: expr(index),
            },
        };
        Some(PlaceView { kind })
    }

    fn pool_slice<T>(
        &self,
        range: IdRange<T>,
        pool: impl FnOnce(&PatternPlacePools) -> &[T],
    ) -> &[T] {
        range
            .get(self.pattern_place_pools.as_deref().map_or(&[], pool))
            .expect("invalid HIR pattern/place pool range")
    }

    fn pattern_literal(&self, slot: LocalSlot<PatternLiteralSlot>) -> &PatternLiteral {
        &self
            .pattern_place_pools
            .as_ref()
            .expect("missing pattern literals")
            .literals[slot.index()]
    }

    fn pattern_bound(&self, id: PatternId, bound: StoredPatternBound) -> PatternBound<'_> {
        match bound {
            StoredPatternBound::Literal(slot) => PatternBound::Literal(self.pattern_literal(slot)),
            StoredPatternBound::Path(path) => PatternBound::Path(self.names.path(path)),
            StoredPatternBound::NonPlainPath(slot) => {
                PatternBound::NonPlainPath(ExprId::new(id.arena(), id.owner(), slot.index()))
            }
            StoredPatternBound::Missing => PatternBound::Missing,
        }
    }
}

fn append_pool<T>(
    pools: &mut Option<Box<PatternPlacePoolsBuilder>>,
    select: impl FnOnce(&mut PatternPlacePoolsBuilder) -> &mut Vec<T>,
    values: impl ExactSizeIterator<Item = T>,
) -> IdRange<T> {
    if values.len() == 0 {
        return IdRange::default();
    }
    let pool = select(pools.get_or_insert_with(Box::default));
    let range = IdRange::new(pool.len(), values.len());
    pool.extend(values);
    range
}

fn store_positional(
    pools: &mut Option<Box<PatternPlacePoolsBuilder>>,
    fields: LoweredPositionalPatterns,
    slot: impl Fn(PatternId) -> LocalSlot<PatternId>,
) -> StoredPositionalPatterns {
    StoredPositionalPatterns {
        elements: append_pool(
            pools,
            |p| &mut p.children,
            fields.elements.into_iter().map(slot),
        ),
        rest: fields.rest.map(|rest| {
            u32::try_from(rest)
                .ok()
                .and_then(|rest| rest.checked_add(1))
                .and_then(NonZeroU32::new)
                .expect("HIR pattern rest capacity exhausted")
        }),
    }
}

fn store_literal(
    pools: &mut Option<Box<PatternPlacePoolsBuilder>>,
    literal: PatternLiteral,
) -> LocalSlot<PatternLiteralSlot> {
    let literals = &mut pools.get_or_insert_with(Box::default).literals;
    let slot = LocalSlot::new(literals.len());
    literals.push(literal);
    slot
}

fn store_bound(
    pools: &mut Option<Box<PatternPlacePoolsBuilder>>,
    names: &mut NameStorage,
    bound: LoweredPatternBound<'_>,
    expr: impl FnOnce(ExprId) -> LocalExprSlot,
) -> StoredPatternBound {
    match bound {
        LoweredPatternBound::Literal(literal) => {
            StoredPatternBound::Literal(store_literal(pools, literal))
        }
        LoweredPatternBound::Path(path) => StoredPatternBound::Path(names.store_path(path)),
        LoweredPatternBound::NonPlainPath(id) => StoredPatternBound::NonPlainPath(expr(id)),
        LoweredPatternBound::Missing => StoredPatternBound::Missing,
    }
}

// A small body can build its rows inline and allocate each slice only once,
// at publication. Source ranges are packed into one slice across categories.
pub(super) type SpanRows = SmallVec<[Span; 4]>;

#[derive(Debug)]
struct Rows<T> {
    nodes: SmallVec<[T; 4]>,
    spans: SpanRows,
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Self {
            nodes: SmallVec::new(),
            spans: SpanRows::new(),
        }
    }
}

impl<T> Rows<T> {
    fn nodes(&self) -> &[T] {
        &self.nodes
    }

    fn push(&mut self, node: T, span: Span) -> usize {
        let index = self.nodes.len();
        self.nodes.push(node);
        self.spans.push(span);
        index
    }

    fn get_mut(&mut self, index: usize) -> &mut T {
        &mut self.nodes[index]
    }

    fn freeze(self) -> (Box<[T]>, SpanRows) {
        let nodes = if self.nodes.spilled() {
            self.nodes.into_boxed_slice()
        } else {
            // Iterator collection may round small capacities up and shrink again.
            let mut exact = Vec::with_capacity(self.nodes.len());
            exact.extend(self.nodes);
            exact.into_boxed_slice()
        };
        (nodes, self.spans)
    }
}
