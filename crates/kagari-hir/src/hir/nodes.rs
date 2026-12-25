//! Owner-local node and source storage for one lowering.

pub(crate) mod qualified_paths;
mod sources;
pub(crate) mod storage;

use std::{
    collections::HashMap,
    iter,
    sync::{Arc, OnceLock},
};

use blake3::Hasher;
use kagari_base::span::Span;

use crate::hir::{
    expr::ExprView,
    ids::{
        BlockId, BodyOwner, ConstId, ExprId, FunctionId, HirOwner, LocalId, LoweringId, PatternId,
        PlaceId, StaticId, StmtId, TypeRefId,
    },
    nodes::{
        qualified_paths::QualifiedPaths,
        sources::BodySourceMap,
        storage::{
            Body, BodyBuilder,
            ty::{TypeBuilder, TypeStorage},
        },
    },
    path::NameStorage,
    pattern::{PatternKind, PatternView},
    place::PlaceView,
    stmt::{BlockView, LocalFunctionSlot, LocalStaticSlot, StmtView, StoredStmtKind},
    ty::{LoweredType, TypeView},
};

/// A provisional name declared by a pattern or closure parameter.
#[derive(Debug, Clone, Copy)]
pub struct Local<'a> {
    pub name: &'a str,
}

/// The category of one source range inside a body-local source map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodySourceKind {
    Expr,
    Stmt,
    Block,
    Place,
    Pattern,
    Type,
    Local,
}

impl BodySourceKind {
    const ALL: [Self; 7] = [
        Self::Expr,
        Self::Stmt,
        Self::Block,
        Self::Place,
        Self::Pattern,
        Self::Type,
        Self::Local,
    ];
}

/// The executable root qualified by this directory's lowering and owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyRoot {
    Block(BlockId),
    Expr(ExprId),
}

#[derive(Debug, Clone)]
struct BodyEntry {
    body: Arc<Body>,
    sources: Arc<BodySourceMap>,
}

#[derive(Debug, Default)]
pub(crate) struct DeclarationTypesBuilder {
    types: TypeBuilder,
    names: NameStorage,
}

impl DeclarationTypesBuilder {
    pub(crate) fn alloc(
        &mut self,
        arena: LoweringId,
        span: Span,
        input: LoweredType<'_>,
    ) -> TypeRefId {
        self.types
            .alloc(arena, HirOwner::Declaration, span, input, &mut self.names)
    }
}

/// The node directory of a single lowering. It owns one set of node and span
/// slots for each body and a separate declaration type-syntax arena.
///
/// In `fn a() { 1 } fn b() { 2 }`, each expression can occupy local slot zero.
/// A qualified ID carries the lowering and the owner; a checked body view further
/// restricts lookup to the selected owner. Neither the slot nor the owner alone
/// identifies a node in a retained or edited source snapshot.
#[derive(Debug, Clone, Default)]
pub struct HirNodes {
    arena: LoweringId,
    declarations: TypeStorage,
    declaration_names: NameStorage,
    declaration_spans: Box<[Span]>,
    functions: Vec<Option<BodyEntry>>,
    consts: Vec<Option<BodyEntry>>,
    statics: Vec<Option<BodyEntry>>,
    // These links depend on module declaration order, unlike the body payloads.
    local_functions: HashMap<BodyOwner, Vec<FunctionId>>,
    local_statics: HashMap<BodyOwner, Vec<StaticId>>,
    qualified_paths: OnceLock<QualifiedPaths>,
}

impl HirNodes {
    /// Returns the identity of this lowering, not a function or source revision.
    pub fn arena(&self) -> LoweringId {
        self.arena
    }

    pub(crate) fn finish_declaration_types(&mut self, mut builder: DeclarationTypesBuilder) {
        builder.names.finish();
        let (types, spans) = builder.types.freeze();
        self.declarations = types;
        self.declaration_spans = spans.into_boxed_slice();
        self.declaration_names = builder.names;
    }

    pub(crate) fn finish_body(&mut self, builder: BodyBuilder, root: BodyRoot) {
        assert_eq!(self.arena, builder.arena(), "foreign HIR body builder");
        let (entries, index) = match builder.owner() {
            BodyOwner::Function(id) => (&mut self.functions, id.index()),
            BodyOwner::Const(id) => (&mut self.consts, id.index()),
            BodyOwner::Static(id) => (&mut self.statics, id.index()),
        };
        if index >= entries.len() {
            entries.resize_with(index + 1, || None);
        }
        assert!(entries[index].is_none(), "body already published");
        let (body, sources) = builder.freeze(root);
        entries[index] = Some(BodyEntry { body, sources });
    }

    fn entry(&self, owner: BodyOwner) -> Option<&BodyEntry> {
        let (entries, index) = match owner {
            BodyOwner::Function(id) => (&self.functions, id.index()),
            BodyOwner::Const(id) => (&self.consts, id.index()),
            BodyOwner::Static(id) => (&self.statics, id.index()),
        };
        entries.get(index)?.as_ref()
    }

    fn owned_entry(&self, arena: LoweringId, owner: HirOwner) -> Option<&BodyEntry> {
        let HirOwner::Body(owner) = owner else {
            return None;
        };
        (arena == self.arena).then_some(())?;
        self.entry(owner)
    }

    fn entries(&self) -> impl Iterator<Item = (BodyOwner, &BodyEntry)> {
        present(&self.functions, |slot| {
            BodyOwner::Function(FunctionId::new(slot))
        })
        .chain(present(&self.consts, |slot| {
            BodyOwner::Const(ConstId::new(slot))
        }))
        .chain(present(&self.statics, |slot| {
            BodyOwner::Static(StaticId::new(slot))
        }))
    }

    fn bodies(&self) -> impl Iterator<Item = (BodyOwner, &Body)> {
        self.entries()
            .map(|(owner, entry)| (owner, entry.body.as_ref()))
    }

    pub(super) fn encode_body(&self, owner: BodyOwner, hash: &mut Hasher) -> Option<&[FunctionId]> {
        self.entry(owner)?.body.encode_fingerprint(hash);
        Some(self.local_functions.get(&owner).map_or(&[], Vec::as_slice))
    }

    /// Returns the root of an executable declaration in this lowering, if present.
    /// The owner is a declaration slot in this directory, not a cross-module ID.
    pub fn body_root(&self, owner: BodyOwner) -> Option<BodyRoot> {
        Some(self.entry(owner)?.body.root.qualify(self.arena, owner))
    }

    /// Visits relative source slots of just the selected body, without decoding its nodes.
    pub fn body_source_sites(
        &self,
        owner: BodyOwner,
    ) -> impl Iterator<Item = (BodySourceKind, usize, Span)> {
        self.entry(owner).into_iter().flat_map(|entry| {
            BodySourceKind::ALL.into_iter().flat_map(move |kind| {
                entry
                    .sources
                    .rows(kind)
                    .iter()
                    .copied()
                    .enumerate()
                    .map(move |(slot, span)| (kind, slot, span))
            })
        })
    }

    /// Visits expression addresses and spans belonging to this body alone.
    pub fn body_expression_sites(&self, owner: BodyOwner) -> impl Iterator<Item = (ExprId, Span)> {
        self.body_sites(owner, BodySourceKind::Expr)
            .map(move |(slot, span)| (ExprId::new(self.arena, HirOwner::Body(owner), slot), span))
    }

    /// Visits place addresses and spans belonging to this body alone.
    pub fn body_place_sites(&self, owner: BodyOwner) -> impl Iterator<Item = (PlaceId, Span)> {
        self.body_sites(owner, BodySourceKind::Place)
            .map(move |(slot, span)| (PlaceId::new(self.arena, HirOwner::Body(owner), slot), span))
    }

    /// Visits local binding addresses and spans in this body, including
    /// closure parameters and individual leaves of destructuring patterns.
    pub fn body_local_sites(&self, owner: BodyOwner) -> impl Iterator<Item = (LocalId, Span)> {
        self.body_sites(owner, BodySourceKind::Local)
            .map(move |(slot, span)| (LocalId::new(self.arena, HirOwner::Body(owner), slot), span))
    }

    /// Visits pattern addresses and spans belonging to this body alone.
    pub fn body_pattern_sites(&self, owner: BodyOwner) -> impl Iterator<Item = (PatternId, Span)> {
        self.body_sites(owner, BodySourceKind::Pattern)
            .map(move |(slot, span)| {
                (
                    PatternId::new(self.arena, HirOwner::Body(owner), slot),
                    span,
                )
            })
    }

    fn body_sites(
        &self,
        owner: BodyOwner,
        kind: BodySourceKind,
    ) -> impl Iterator<Item = (usize, Span)> {
        self.entry(owner)
            .into_iter()
            .flat_map(move |entry| entry.sources.rows(kind).iter().copied().enumerate())
    }

    /// Looks up a relative source slot in the selected body and category.
    pub fn body_source_span(
        &self,
        owner: BodyOwner,
        kind: BodySourceKind,
        slot: usize,
    ) -> Option<Span> {
        self.entry(owner)?.sources.span(kind, slot)
    }

    pub fn try_expr(&self, id: ExprId) -> Option<ExprView<'_>> {
        self.owned_entry(id.arena(), id.owner())?.body.expr(id)
    }

    pub fn try_expr_span(&self, id: ExprId) -> Option<Span> {
        self.owned_entry(id.arena(), id.owner())?
            .sources
            .span(BodySourceKind::Expr, id.index())
    }

    /// Decodes the expression in its qualified lowering and body without allocating.
    /// Panics for a foreign or invalid ID.
    pub fn expr(&self, id: ExprId) -> ExprView<'_> {
        self.try_expr(id)
            .expect("foreign or invalid HIR expression")
    }

    /// Returns the original expression span; panics for a foreign or invalid ID.
    pub fn expr_span(&self, id: ExprId) -> Span {
        self.try_expr_span(id)
            .expect("foreign or invalid HIR expression")
    }

    /// Visits expression views in owner order, then allocation order within the owner.
    pub fn expressions(&self) -> impl Iterator<Item = (ExprId, ExprView<'_>)> {
        self.bodies().flat_map(move |(owner, body)| {
            (0..body.exprs.len()).map(move |index| {
                let id = ExprId::new(self.arena, HirOwner::Body(owner), index);
                (id, body.expr(id).expect("invalid HIR expression storage"))
            })
        })
    }

    /// Records a file-order link in the parent directory, not the body payload.
    pub(crate) fn alloc_local_function_stmt(
        &mut self,
        parent: &mut BodyBuilder,
        block: BlockId,
        span: Span,
        function: FunctionId,
    ) -> StmtId {
        assert_eq!(self.arena, parent.arena(), "foreign HIR body builder");
        parent.check_block(block);
        let links = self.local_functions.entry(parent.owner()).or_default();
        let slot = LocalFunctionSlot::new(links.len());
        links.push(function);
        parent.alloc_local_function_stmt(span, slot)
    }

    pub(crate) fn alloc_local_static_stmt(
        &mut self,
        parent: &mut BodyBuilder,
        block: BlockId,
        span: Span,
        id: StaticId,
    ) -> StmtId {
        assert_eq!(self.arena, parent.arena(), "foreign HIR body builder");
        parent.check_block(block);
        let links = self.local_statics.entry(parent.owner()).or_default();
        let slot = LocalStaticSlot::new(links.len());
        links.push(id);
        parent.alloc_local_static_stmt(span, slot)
    }

    /// Local static declarations directly owned by this body, in source order.
    /// The owner and returned slots belong to the same module arena.
    pub fn local_statics(&self, owner: BodyOwner) -> &[StaticId] {
        self.local_statics.get(&owner).map_or(&[], Vec::as_slice)
    }

    fn stmt_view(&self, id: StmtId, node: &StoredStmtKind) -> StmtView {
        let HirOwner::Body(owner) = id.owner() else {
            unreachable!("validated statement owner")
        };
        node.view(
            id,
            |slot| self.local_functions[&owner][slot.index()],
            |slot| self.local_statics[&owner][slot.index()],
        )
    }

    /// Decodes a statement in its qualified lowering and body, or returns `None`.
    pub fn try_stmt(&self, id: StmtId) -> Option<StmtView> {
        let node = self
            .owned_entry(id.arena(), id.owner())?
            .body
            .stmts
            .get(id.index())?;
        Some(self.stmt_view(id, node))
    }

    pub fn try_stmt_span(&self, id: StmtId) -> Option<Span> {
        self.owned_entry(id.arena(), id.owner())?
            .sources
            .span(BodySourceKind::Stmt, id.index())
    }

    /// Decodes the statement's qualified links; panics for a foreign or invalid ID.
    pub fn stmt(&self, id: StmtId) -> StmtView {
        self.try_stmt(id).expect("foreign or invalid HIR statement")
    }

    /// Looks up the statement's source range; panics for a foreign or invalid ID.
    pub fn stmt_span(&self, id: StmtId) -> Span {
        self.try_stmt_span(id)
            .expect("foreign or invalid HIR statement")
    }

    /// Decodes statements in owner order, then in allocation order within the owner.
    pub fn statements(&self) -> impl Iterator<Item = (StmtId, StmtView)> {
        self.bodies()
            .flat_map(move |(owner, body)| self.statement_views(owner, body))
    }

    /// Visits only the statements of a selected body, including its closures.
    pub fn body_statements(&self, owner: BodyOwner) -> impl Iterator<Item = (StmtId, StmtView)> {
        self.entry(owner)
            .into_iter()
            .flat_map(move |entry| self.statement_views(owner, &entry.body))
    }

    fn statement_views<'a>(
        &'a self,
        owner: BodyOwner,
        body: &'a Body,
    ) -> impl Iterator<Item = (StmtId, StmtView)> + 'a {
        body.stmts.iter().enumerate().map(move |(index, node)| {
            let id = StmtId::new(self.arena, HirOwner::Body(owner), index);
            (id, self.stmt_view(id, node))
        })
    }

    pub fn try_place(&self, id: PlaceId) -> Option<PlaceView<'_>> {
        self.owned_entry(id.arena(), id.owner())?.body.place(id)
    }

    pub fn try_place_span(&self, id: PlaceId) -> Option<Span> {
        self.owned_entry(id.arena(), id.owner())?
            .sources
            .span(BodySourceKind::Place, id.index())
    }

    /// Decodes a place from the matching lowering and body; panics for an invalid ID.
    pub fn place(&self, id: PlaceId) -> PlaceView<'_> {
        self.try_place(id).expect("foreign or invalid HIR place")
    }

    /// Returns the place's source span; panics for a foreign or invalid ID.
    pub fn place_span(&self, id: PlaceId) -> Span {
        self.try_place_span(id)
            .expect("foreign or invalid HIR place")
    }

    /// Visits place views in owner order, then allocation order within the owner.
    pub fn places(&self) -> impl Iterator<Item = (PlaceId, PlaceView<'_>)> {
        self.bodies().flat_map(move |(owner, body)| {
            (0..body.places.len()).map(move |index| {
                let id = PlaceId::new(self.arena, HirOwner::Body(owner), index);
                (id, body.place(id).expect("invalid HIR place storage"))
            })
        })
    }

    pub fn try_pattern(&self, id: PatternId) -> Option<PatternView<'_>> {
        self.owned_entry(id.arena(), id.owner())?.body.pattern(id)
    }

    pub fn try_pattern_span(&self, id: PatternId) -> Option<Span> {
        self.owned_entry(id.arena(), id.owner())?
            .sources
            .span(BodySourceKind::Pattern, id.index())
    }

    /// Decodes a pattern from the matching lowering and body; panics for an invalid ID.
    pub fn pattern(&self, id: PatternId) -> PatternView<'_> {
        self.try_pattern(id)
            .expect("foreign or invalid HIR pattern")
    }

    /// Returns the pattern's source span; panics for a foreign or invalid ID.
    pub fn pattern_span(&self, id: PatternId) -> Span {
        self.try_pattern_span(id)
            .expect("foreign or invalid HIR pattern")
    }

    /// Visits pattern views in owner order, then allocation order within the owner.
    pub fn patterns(&self) -> impl Iterator<Item = (PatternId, PatternView<'_>)> {
        self.bodies().flat_map(move |(owner, body)| {
            (0..body.patterns.len()).map(move |index| {
                let id = PatternId::new(self.arena, HirOwner::Body(owner), index);
                (id, body.pattern(id).expect("invalid HIR pattern storage"))
            })
        })
    }

    pub fn try_local(&self, id: LocalId) -> Option<(Local<'_>, Span)> {
        let entry = self.owned_entry(id.arena(), id.owner())?;
        let &symbol = entry.body.locals.get(id.index())?;
        Some((
            Local {
                name: entry.body.names.resolve(symbol),
            },
            entry.sources.span(BodySourceKind::Local, id.index())?,
        ))
    }

    /// Borrows a local name from its owning body; panics for foreign or invalid IDs.
    pub fn local(&self, id: LocalId) -> Local<'_> {
        let body = &self
            .owned_entry(id.arena(), id.owner())
            .expect("foreign HIR local owner")
            .body;
        let symbol = *body.locals.get(id.index()).expect("invalid HIR local");
        Local {
            name: body.names.resolve(symbol),
        }
    }

    /// Looks up the local's range in the same body; panics for foreign or invalid IDs.
    pub fn local_span(&self, id: LocalId) -> Span {
        self.owned_entry(id.arena(), id.owner())
            .and_then(|entry| entry.sources.span(BodySourceKind::Local, id.index()))
            .expect("foreign or invalid HIR local")
    }

    /// Visits local names in owner order, then in allocation order within the owner.
    pub fn locals(&self) -> impl Iterator<Item = (LocalId, Local<'_>)> {
        self.bodies().flat_map(move |(owner, body)| {
            body.locals.iter().enumerate().map(move |(index, &symbol)| {
                (
                    LocalId::new(self.arena, HirOwner::Body(owner), index),
                    Local {
                        name: body.names.resolve(symbol),
                    },
                )
            })
        })
    }

    /// Looks up a block and its source range in the exact lowering.
    pub fn try_block(&self, id: BlockId) -> Option<(BlockView<'_>, Span)> {
        let entry = self.owned_entry(id.arena(), id.owner())?;
        Some((
            entry.body.block(id)?,
            entry.sources.span(BodySourceKind::Block, id.index())?,
        ))
    }

    /// Looks up the block in its qualified lowering and body; panics for an invalid ID.
    pub fn block(&self, id: BlockId) -> BlockView<'_> {
        self.owned_entry(id.arena(), id.owner())
            .and_then(|entry| entry.body.block(id))
            .expect("foreign or invalid HIR block")
    }

    /// Looks up the block's range in the same lowering; panics for an invalid ID.
    pub fn block_span(&self, id: BlockId) -> Span {
        self.owned_entry(id.arena(), id.owner())
            .and_then(|entry| entry.sources.span(BodySourceKind::Block, id.index()))
            .expect("foreign or invalid HIR block")
    }

    /// Visits blocks in owner order, then in allocation order within the owner.
    pub fn blocks(&self) -> impl Iterator<Item = (BlockId, BlockView<'_>)> {
        self.bodies().flat_map(move |(owner, body)| {
            body.blocks().map(move |index| {
                let id = BlockId::new(self.arena, HirOwner::Body(owner), index);
                let block = body.block(id).expect("invalid HIR block storage");
                (id, block)
            })
        })
    }

    fn type_storage(&self, id: TypeRefId) -> Option<(&TypeStorage, &NameStorage)> {
        if id.arena() != self.arena {
            return None;
        }
        match id.owner() {
            HirOwner::Declaration => Some((&self.declarations, &self.declaration_names)),
            HirOwner::Body(owner) => {
                let body = &self.entry(owner)?.body;
                Some((body.types.as_deref()?, &body.names))
            }
        }
    }

    fn type_storages(&self) -> impl Iterator<Item = (TypeRefId, &TypeStorage, &NameStorage)> {
        iter::once((
            HirOwner::Declaration,
            &self.declarations,
            &self.declaration_names,
        ))
        .chain(self.bodies().filter_map(|(owner, body)| {
            Some((HirOwner::Body(owner), body.types.as_deref()?, &body.names))
        }))
        .flat_map(move |(owner, types, names)| {
            (0..types.len())
                .map(move |index| (TypeRefId::new(self.arena, owner, index), types, names))
        })
    }

    /// Visits header type syntax first, then body type syntax in owner order.
    pub fn types(&self) -> impl Iterator<Item = (TypeRefId, TypeView<'_>)> {
        self.type_storages().map(|(id, types, names)| {
            (id, types.view(id, names).expect("invalid HIR type storage"))
        })
    }

    /// Visits qualified type references and spans in the same order as [`Self::types`],
    /// without decoding syntax.
    pub fn type_ref_sites(&self) -> impl Iterator<Item = (TypeRefId, Span)> {
        iter::once((HirOwner::Declaration, self.declaration_spans.as_ref()))
            .chain(self.entries().map(|(owner, entry)| {
                (
                    HirOwner::Body(owner),
                    entry.sources.rows(BodySourceKind::Type),
                )
            }))
            .flat_map(move |(owner, spans)| {
                spans
                    .iter()
                    .enumerate()
                    .map(move |(index, &span)| (TypeRefId::new(self.arena, owner, index), span))
            })
    }

    /// Visits type reference addresses and spans for the selected body only.
    pub fn body_type_ref_sites(&self, owner: BodyOwner) -> impl Iterator<Item = (TypeRefId, Span)> {
        self.body_sites(owner, BodySourceKind::Type)
            .map(move |(slot, span)| {
                (
                    TypeRefId::new(self.arena, HirOwner::Body(owner), slot),
                    span,
                )
            })
    }

    /// Decodes syntax in the matching declaration or body arena without allocating.
    /// Panics for a foreign or invalid ID.
    pub fn type_ref(&self, id: TypeRefId) -> TypeView<'_> {
        self.type_storage(id)
            .and_then(|(types, names)| types.view(id, names))
            .expect("foreign or invalid HIR type reference")
    }

    /// Looks up a type reference's span in the matching lowering; panics for an invalid ID.
    pub fn type_ref_span(&self, id: TypeRefId) -> Span {
        self.try_type_ref_span(id)
            .expect("foreign or invalid HIR type reference")
    }

    pub fn try_type_ref_span(&self, id: TypeRefId) -> Option<Span> {
        (id.arena() == self.arena).then_some(())?;
        match id.owner() {
            HirOwner::Declaration => self.declaration_spans.get(id.index()).copied(),
            HirOwner::Body(owner) => self
                .entry(owner)?
                .sources
                .span(BodySourceKind::Type, id.index()),
        }
    }

    /// Visits a declaration pattern's provisional name leaves in source order.
    ///
    /// Traversal is depth-first through tuples, struct fields (not declaration
    /// slot order), and constructor payloads. Only the first `Or` alternative
    /// supplies canonical bindings, matching lexical publication. For example,
    /// `val (x, Point { y: z, .. }) = value;` yields `[(x_local, "x"),
    /// (z_local, "z")]`. Wildcards, literals and ranges supply no binding.
    ///
    /// This is structural traversal, not resolution or validation: names borrow
    /// this body, duplicates/recovery names are retained, and even a refutable
    /// constructor's payload leaves are returned. Use it only for declaration
    /// patterns, where bare names always bind. Match/for/condition names can
    /// instead denote variants and require their resolved-name policy.
    ///
    /// Panics for foreign or invalid pattern IDs.
    pub fn try_for_each_pattern_binding<'a, E>(
        &'a self,
        pattern: PatternId,
        mut visit: impl FnMut(LocalId, &'a str) -> Result<(), E>,
    ) -> Result<(), E> {
        self.visit_pattern_names(pattern, &mut |_, local| {
            visit(local, self.local(local).name)
        })
    }

    pub fn visit_pattern_names<E>(
        &self,
        pattern: PatternId,
        visit: &mut impl FnMut(PatternId, LocalId) -> Result<(), E>,
    ) -> Result<(), E> {
        match self.pattern(pattern).kind {
            PatternKind::Name { local } => visit(pattern, local)?,
            PatternKind::Or(alternatives) => {
                if let Some(first) = alternatives.first() {
                    self.visit_pattern_names(first, visit)?;
                }
            }
            PatternKind::Tuple(fields) | PatternKind::EnumVariant { fields, .. } => {
                for child in fields.elements.iter() {
                    self.visit_pattern_names(child, visit)?;
                }
            }
            PatternKind::Struct { fields, .. } => {
                for field in fields.iter() {
                    self.visit_pattern_names(field.pattern, visit)?;
                }
            }
            PatternKind::Missing
            | PatternKind::Wildcard
            | PatternKind::Literal(_)
            | PatternKind::Range { .. } => {}
        }
        Ok(())
    }
}

fn present(
    entries: &[Option<BodyEntry>],
    owner: fn(usize) -> BodyOwner,
) -> impl Iterator<Item = (BodyOwner, &BodyEntry)> {
    entries
        .iter()
        .enumerate()
        .filter_map(move |(index, entry)| Some((owner(index), entry.as_ref()?)))
}

#[cfg(test)]
mod tests {
    use std::{
        array,
        panic::{AssertUnwindSafe, catch_unwind},
        ptr,
    };

    use kagari_base::span::Span;

    use crate::hir::{
        expr::{ExprKind, LoweredExpr, LoweredExprPath},
        ids::{BodyOwner, ExprId, FunctionId, HirOwner, LoweringId, PatternId, PlaceId, StmtId},
        item::Module,
        nodes::{BodyRoot, DeclarationTypesBuilder, HirNodes, storage::BodyBuilder},
        path::Path,
        pattern::{LoweredPattern, LoweredPatternField, LoweredPositionalPatterns, PatternKind},
        place::{LoweredPlace, PlaceKind},
        stmt::StmtKind,
        ty::LoweredType,
    };

    #[test]
    fn names_share_spelling_across_pools_but_not_across_owners() {
        let mut nodes = HirNodes::default();
        let span = Span::default();
        let function = BodyOwner::Function(FunctionId::new(0));
        let mut body = BodyBuilder::new(nodes.arena(), function);
        let sibling = BodyOwner::Function(FunctionId::new(1));
        let mut other_body = BodyBuilder::new(nodes.arena(), sibling);
        let mut declarations = DeclarationTypesBuilder::default();
        let local = body.alloc_local(span, "value".into());
        let other_local = other_body.alloc_local(span, "value".into());
        let expr = body.alloc_expr(
            span,
            LoweredExpr::Name {
                path: LoweredExprPath::Plain(Path::single("value")),
            },
        );
        let ty = body.alloc_type_ref(span, LoweredType::named("value"));
        let header = declarations.alloc(nodes.arena(), span, LoweredType::named("value"));
        let other_header = declarations.alloc(nodes.arena(), span, LoweredType::named("value"));
        let block = body.reserve_block(span);
        let sibling_block = other_body.reserve_block(span);
        nodes.finish_body(body, BodyRoot::Block(block));
        nodes.finish_body(other_body, BodyRoot::Block(sibling_block));
        nodes.finish_declaration_types(declarations);

        let ExprKind::Name { path } = nodes.expr(expr).kind else {
            panic!("expected a name expression");
        };
        let type_name = |id| {
            nodes
                .type_ref(id)
                .kind
                .path()
                .unwrap()
                .single_name()
                .unwrap()
        };
        let name = nodes.local(local).name;
        assert_eq!(name, "value");
        assert!(ptr::eq(name, path.names(&nodes).single_name().unwrap()));
        assert!(ptr::eq(name, type_name(ty)));
        assert!(ptr::eq(type_name(header), type_name(other_header)));
        for other in [nodes.local(other_local).name, type_name(header)] {
            assert_eq!(other, name);
            assert!(!ptr::eq(other, name));
        }
    }

    #[test]
    fn node_spans_follow_category_and_slot() {
        let mut module = Module::default();
        let nodes = &mut module.nodes;
        let function = BodyOwner::Function(FunctionId::new(0));
        let mut body = BodyBuilder::new(nodes.arena(), function);
        let [
            expr_span,
            stmt_span,
            block_span,
            place_span,
            pattern_span,
            type_span,
            local_span,
        ] = array::from_fn(|i| Span::new(i + 1, i + 2));
        let expr = body.alloc_expr(expr_span, LoweredExpr::Missing);
        let stmt = body.alloc_stmt(stmt_span, StmtKind::Expr(expr));
        let block = body.reserve_block(block_span);
        let nested = body.reserve_block(block_span);
        let nested_stmt = body.alloc_stmt(stmt_span, StmtKind::Expr(expr));
        body.finish_block(nested, &[nested_stmt], None);
        let later_stmt = body.alloc_stmt(stmt_span, StmtKind::Expr(expr));
        body.finish_block(block, &[stmt, later_stmt], Some(expr));
        let place = body.alloc_place(place_span, LoweredPlace::Expr(expr));
        let local = body.alloc_local(local_span, "x".into());
        let pattern = body.alloc_pattern(pattern_span, LoweredPattern::Name { local });
        let ty = body.alloc_type_ref(type_span, LoweredType::named("i32"));
        let mut declarations = DeclarationTypesBuilder::default();
        let header_span = Span::new(20, 23);
        let header_ty = declarations.alloc(nodes.arena(), header_span, LoweredType::named("i32"));
        let recovery = body.alloc_expr(Span::default(), LoweredExpr::Missing);

        nodes.finish_body(body, BodyRoot::Block(block));
        nodes.finish_declaration_types(declarations);
        let cloned = module.clone();
        assert_eq!(
            cloned.nodes.body_root(function),
            Some(BodyRoot::Block(block))
        );
        assert_eq!(cloned.type_ref_span(header_ty), header_span);
        assert!(
            cloned
                .nodes
                .type_ref_sites()
                .eq([(header_ty, header_span), (ty, type_span)])
        );
        assert!(
            cloned
                .nodes
                .try_expr_span(ExprId::new(expr.arena(), expr.owner(), 2))
                .is_none()
        );
        assert_eq!(cloned.expr_span(expr), expr_span);
        assert_eq!(cloned.stmt_span(stmt), stmt_span);
        assert_eq!(cloned.block_span(block), block_span);
        let view = cloned.block(block);
        assert!(view.statements().eq([stmt, later_stmt]));
        assert_eq!(view.tail_expr(), Some(expr));
        assert!(cloned.block(nested).statements().eq([nested_stmt]));
        assert_eq!(cloned.block(nested).tail_expr(), None);
        assert_eq!(cloned.place_span(place), place_span);
        assert_eq!(cloned.pattern_span(pattern), pattern_span);
        assert_eq!(cloned.type_ref_span(ty), type_span);
        assert_eq!(cloned.local_span(local), local_span);
        assert_eq!(cloned.expr_span(recovery), Span::default());
    }

    #[test]
    fn expression_ranges_keep_child_order_and_explicit_empty_type_arguments() {
        let mut nodes = HirNodes::default();
        let function = BodyOwner::Function(FunctionId::new(0));
        let mut body = BodyBuilder::new(nodes.arena(), function);
        let span = Span::new(7, 19);
        let first = body.alloc_expr(span, LoweredExpr::Missing);
        let second = body.alloc_expr(span, LoweredExpr::Missing);
        let inner = body.alloc_expr(
            span,
            LoweredExpr::Call {
                callee: first,
                args: smallvec::smallvec![second],
                type_args: Some(Default::default()),
            },
        );
        let ty = body.alloc_type_ref(span, LoweredType::named("i32"));
        let outer = body.alloc_expr(
            span,
            LoweredExpr::Call {
                callee: inner,
                args: smallvec::smallvec![second, inner, first, second, first],
                type_args: Some(smallvec::smallvec![ty]),
            },
        );
        let bare = body.alloc_expr(
            span,
            LoweredExpr::Call {
                callee: first,
                args: Default::default(),
                type_args: None,
            },
        );

        let block = body.reserve_block(span);
        nodes.finish_body(body, BodyRoot::Block(block));
        let ExprKind::Call {
            callee,
            args,
            type_args: Some(types),
        } = nodes.expr(outer).kind
        else {
            panic!("expected outer call with type arguments");
        };
        assert_eq!(callee, inner);
        assert!(args.iter().eq([second, inner, first, second, first]));
        assert!(types.iter().eq([ty]));
        assert_eq!(args.get(5), None);

        let ExprKind::Call {
            args,
            type_args: Some(types),
            ..
        } = nodes.expr(inner).kind
        else {
            panic!("expected recovered inner call with explicit empty type arguments");
        };
        assert!(args.iter().eq([second]));
        assert!(types.is_empty());
        assert!(
            matches!(nodes.expr(bare).kind, ExprKind::Call { args, type_args: None, .. } if args.is_empty())
        );
    }

    #[test]
    fn call_fingerprint_preserves_argument_edges_and_explicit_empty_type_arguments() {
        let fingerprint = |reverse_args, type_args| {
            let mut module = Module::default();
            let owner = BodyOwner::Function(FunctionId::new(0));
            let mut body = BodyBuilder::new(module.nodes.arena(), owner);
            let span = Span::default();
            let callee = body.alloc_expr(span, LoweredExpr::Missing);
            let first = body.alloc_expr(span, LoweredExpr::Tuple(Default::default()));
            let second = body.alloc_expr(
                span,
                LoweredExpr::Array {
                    elements: Default::default(),
                    element_type: None,
                },
            );
            let args = if reverse_args {
                [second, first]
            } else {
                [first, second]
            };
            let call = body.alloc_expr(
                span,
                LoweredExpr::Call {
                    callee,
                    args: args.into_iter().collect(),
                    type_args,
                },
            );
            let block = body.reserve_block(span);
            body.finish_block(block, &[], Some(call));
            module.nodes.finish_body(body, BodyRoot::Block(block));
            module.body_content_hash(owner).unwrap()
        };
        let baseline = fingerprint(false, None);
        // Change only the child edges or the presence bit, not the target rows.
        assert_ne!(baseline, fingerprint(true, None));
        assert_ne!(baseline, fingerprint(false, Some(Default::default())));
    }

    #[test]
    fn pattern_and_place_allocators_check_links_before_erasing_ownership() {
        let mut nodes = HirNodes::default();
        let other_arena = LoweringId::default();
        let function = BodyOwner::Function(FunctionId::new(0));
        let mut body = BodyBuilder::new(nodes.arena(), function);
        let owner = HirOwner::Body(function);
        let other = BodyOwner::Function(FunctionId::new(1));
        let mut other_body = BodyBuilder::new(nodes.arena(), other);
        let span = Span::default();
        let local = body.alloc_local(span, "own".into());
        let foreign_local = other_body.alloc_local(span, "foreign".into());
        let pat = body.alloc_pattern(span, LoweredPattern::Name { local });
        let foreign_pat = other_body.alloc_pattern(span, LoweredPattern::Wildcard);
        let expr = body.alloc_expr(span, LoweredExpr::Missing);
        let foreign_expr = other_body.alloc_expr(span, LoweredExpr::Missing);
        let base = body.alloc_place(span, LoweredPlace::Expr(expr));
        let foreign_base = other_body.alloc_place(span, LoweredPlace::Expr(foreign_expr));
        let arena = nodes.arena();
        assert_eq!(local.index(), foreign_local.index());
        assert_eq!(pat.index(), foreign_pat.index());
        assert_eq!(expr.index(), foreign_expr.index());
        assert_eq!(base.index(), foreign_base.index());

        for input in [
            LoweredPattern::Name {
                local: foreign_local,
            },
            LoweredPattern::Or([pat, foreign_pat].into_iter().collect()),
            LoweredPattern::Tuple(LoweredPositionalPatterns {
                elements: [PatternId::new(arena, owner, pat.index() + 1)]
                    .into_iter()
                    .collect(),
                rest: None,
            }),
            LoweredPattern::Struct {
                path: Path::single("Point"),
                fields: [LoweredPatternField {
                    name: "x".into(),
                    pattern: PatternId::new(other_arena, owner, pat.index()),
                }]
                .into_iter()
                .collect(),
                has_rest: false,
            },
        ] {
            let error =
                catch_unwind(AssertUnwindSafe(|| body.alloc_pattern(span, input))).unwrap_err();
            assert_eq!(
                error.downcast_ref::<&str>(),
                Some(&"foreign or invalid HIR pattern/place child")
            );
        }
        for input in [
            LoweredPlace::Expr(ExprId::new(arena, owner, expr.index() + 1)),
            LoweredPlace::Field {
                base: foreign_base,
                name: "field".into(),
            },
            LoweredPlace::Index {
                base,
                index: ExprId::new(other_arena, owner, expr.index()),
            },
        ] {
            let error =
                catch_unwind(AssertUnwindSafe(|| body.alloc_place(span, input))).unwrap_err();
            assert_eq!(
                error.downcast_ref::<&str>(),
                Some(&"foreign or invalid HIR pattern/place child")
            );
        }
        let pair = body.alloc_pattern(
            span,
            LoweredPattern::Tuple(LoweredPositionalPatterns {
                elements: [pat].into_iter().collect(),
                rest: Some(0),
            }),
        );
        let index = body.alloc_place(span, LoweredPlace::Index { base, index: expr });
        let block = body.reserve_block(span);
        let other_block = other_body.reserve_block(span);
        nodes.finish_body(body, BodyRoot::Block(block));
        nodes.finish_body(other_body, BodyRoot::Block(other_block));
        assert!(
            nodes
                .try_pattern(PatternId::new(arena, owner, pat.index() + 2))
                .is_none()
        );
        assert!(
            nodes
                .try_place(PlaceId::new(arena, owner, base.index() + 2))
                .is_none()
        );

        let PatternKind::Tuple(fields) = nodes.pattern(pair).kind else {
            panic!("tuple pattern")
        };
        assert!(fields.elements.iter().eq([pat]));
        assert!(fields.slots(2).unwrap().eq([1]));
        assert!(
            matches!(nodes.place(index).kind, PlaceKind::Index { base: b, index: i } if (b, i) == (base, expr))
        );
    }

    #[test]
    fn block_and_statement_children_require_the_expected_arena_owner_and_slot() {
        let mut nodes = HirNodes::default();
        let function = BodyOwner::Function(FunctionId::new(0));
        let mut body = BodyBuilder::new(nodes.arena(), function);
        let owner = HirOwner::Body(function);
        let other = BodyOwner::Function(FunctionId::new(1));
        let mut other_body = BodyBuilder::new(nodes.arena(), other);
        let span = Span::default();
        let block = body.reserve_block(span);
        let local = body.alloc_expr(span, LoweredExpr::Missing);
        let foreign = other_body.alloc_expr(span, LoweredExpr::Missing);
        let stmt = body.alloc_stmt(span, StmtKind::Expr(local));
        let foreign_stmt = other_body.alloc_stmt(span, StmtKind::Expr(foreign));
        assert_eq!(local.index(), foreign.index());
        assert_eq!(stmt.index(), foreign_stmt.index());
        let arena = nodes.arena();
        let different_arena = LoweringId::default();
        for invalid in [
            foreign,
            ExprId::new(different_arena, owner, local.index()),
            ExprId::new(arena, owner, local.index() + 1),
        ] {
            let error = catch_unwind(AssertUnwindSafe(|| {
                body.alloc_stmt(span, StmtKind::Expr(invalid));
            }))
            .unwrap_err();
            assert_eq!(
                error.downcast_ref::<&str>(),
                Some(&"foreign or invalid HIR statement child: exprs"),
            );
        }
        for (edge, message) in [
            (
                (foreign_stmt, local),
                "foreign or invalid HIR block statement",
            ),
            (
                (StmtId::new(different_arena, owner, stmt.index()), local),
                "foreign or invalid HIR block statement",
            ),
            (
                (StmtId::new(arena, owner, stmt.index() + 1), local),
                "foreign or invalid HIR block statement",
            ),
            ((stmt, foreign), "foreign or invalid HIR block tail"),
            (
                (stmt, ExprId::new(different_arena, owner, local.index())),
                "foreign or invalid HIR block tail",
            ),
            (
                (stmt, ExprId::new(arena, owner, local.index() + 1)),
                "foreign or invalid HIR block tail",
            ),
        ] {
            let (statement, tail) = edge;
            let error = catch_unwind(AssertUnwindSafe(|| {
                body.finish_block(block, &[stmt, statement], Some(tail));
            }))
            .unwrap_err();
            assert_eq!(error.downcast_ref::<&str>(), Some(&message));
        }
        body.finish_block(block, &[stmt], Some(local));
        let other_block = other_body.reserve_block(span);
        nodes.finish_body(body, BodyRoot::Block(block));
        nodes.finish_body(other_body, BodyRoot::Block(other_block));
        assert!(
            nodes
                .try_stmt(StmtId::new(arena, owner, stmt.index() + 1))
                .is_none()
        );
        assert!(matches!(nodes.stmt(stmt).kind, StmtKind::Expr(id) if id == local));
        assert!(matches!(nodes.stmt(foreign_stmt).kind, StmtKind::Expr(id) if id == foreign));
        let view = nodes.block(block);
        assert!(view.statements().eq([stmt]));
        assert_eq!(view.tail_expr(), Some(local));
    }
}
