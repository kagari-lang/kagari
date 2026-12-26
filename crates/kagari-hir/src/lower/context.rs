//! Shared HIR construction state, synchronized allocation and source-range helpers.

use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_syntax::ast::{
    borrow::AstNode,
    expr::{BinaryOp as AstBinaryOp, Pattern},
    site::Required,
};
use std::mem;

use crate::hir::{
    attribute::AttributeFact,
    expr::{LoweredExpr, ops::BinaryOp},
    ids::{
        BlockId, BodyOwner, ExprId, FunctionId, GenericParamId, HirOwner, LocalId, PatternId,
        PlaceId, StaticId, StmtId, TypeRefId,
    },
    item::{
        Module,
        behavior::GenericParam,
        function::Function,
        source_map::{AttributeSite, DeclarationSite},
    },
    nodes::{BodyRoot, DeclarationTypesBuilder, storage::BodyBuilder},
    path::Path,
    pattern::LoweredPattern,
    place::LoweredPlace,
    stmt::StmtKind,
    ty::LoweredType,
};

/// Construction state for the active HIR owner.
///
/// Header sites and node spans belong to the same lowering as their payloads.
pub(crate) struct Lowerer {
    /// Reserved declaration slots, finalized only when all nested lowering completes.
    pub(crate) functions: Vec<Option<Function>>,
    pub(crate) attributes: Vec<(AttributeFact, AttributeSite)>,
    /// Block currently receiving statements; saved/restored across nested blocks.
    pub(crate) current_block: Option<BlockId>,
    /// Cancellation observed by traversal loops; publication callers reject cancelled work.
    pub(crate) cancel: CancellationToken,
    owner: HirOwner,
    body: Option<BodyBuilder>,
    declaration_types: DeclarationTypesBuilder,

    /// Declarations and node rows being built; unresolved until later analysis.
    pub(crate) module: Module,
}

impl Lowerer {
    /// Creates module storage with a fresh lowering identity.
    pub(crate) fn new(cancel: CancellationToken) -> Self {
        Self {
            functions: Vec::new(),
            attributes: Vec::new(),
            current_block: None,
            cancel,
            owner: HirOwner::Declaration,
            body: None,
            declaration_types: DeclarationTypesBuilder::default(),

            module: Module::default(),
        }
    }

    /// Publishes the complete module after traversal.
    pub(crate) fn finish(mut self) -> Module {
        self.module.headers.functions = self
            .functions
            .into_iter()
            .map(|slot| slot.expect("completed function lowering"))
            .collect();
        // Trait/impl lowering visits member categories rather than authored order.
        self.attributes.sort_by_key(|(_, site)| site.full.start);
        (
            self.module.headers.attributes,
            self.module.item_sources.attributes,
        ) = self.attributes.into_iter().unzip();
        self.module
            .nodes
            .finish_declaration_types(self.declaration_types);
        self.module
    }

    pub(crate) fn set_owner(&mut self, owner: HirOwner) -> HirOwner {
        mem::replace(&mut self.owner, owner)
    }

    pub(crate) fn lower_body(
        &mut self,
        owner: BodyOwner,
        lower: impl FnOnce(&mut Self) -> BodyRoot,
    ) {
        let previous_owner = self.set_owner(HirOwner::Body(owner));
        let previous_body = self
            .body
            .replace(BodyBuilder::new(self.module.nodes.arena(), owner));
        let root = lower(self);
        let builder = mem::replace(&mut self.body, previous_body).expect("active body builder");
        self.module.nodes.finish_body(builder, root);
        self.set_owner(previous_owner);
    }

    pub(crate) fn body_mut(&mut self) -> &mut BodyBuilder {
        assert!(
            matches!(self.owner, HirOwner::Body(_)),
            "expected an executable owner"
        );
        self.body.as_mut().expect("active body builder")
    }

    pub(crate) fn alloc_local_function_stmt(
        &mut self,
        block: BlockId,
        span: Span,
        function: FunctionId,
    ) -> StmtId {
        let body = self.body.as_mut().expect("active body builder");
        self.module
            .nodes
            .alloc_local_function_stmt(body, block, span, function)
    }

    pub(crate) fn alloc_local_static_stmt(
        &mut self,
        block: BlockId,
        span: Span,
        id: StaticId,
    ) -> StmtId {
        let body = self.body.as_mut().expect("active body builder");
        self.module
            .nodes
            .alloc_local_static_stmt(body, block, span, id)
    }

    /// Reserves a function slot before lowering its children.
    pub(crate) fn reserve_function(&mut self) -> FunctionId {
        let id = FunctionId::new(self.functions.len());
        self.functions.push(None);
        id
    }

    /// Fills a reserved function slot exactly once.
    pub(crate) fn finish_function(&mut self, function: Function) {
        let slot = &mut self.functions[function.id.index()];
        assert!(slot.is_none());
        *slot = Some(function);
    }

    pub(crate) fn reserve_block(&mut self, span: Span) -> BlockId {
        self.body_mut().reserve_block(span)
    }

    pub(crate) fn alloc_stmt(&mut self, span: Span, kind: StmtKind) -> StmtId {
        self.body_mut().alloc_stmt(span, kind)
    }

    pub(crate) fn alloc_expr(&mut self, span: Span, kind: LoweredExpr<'_>) -> ExprId {
        self.body_mut().alloc_expr(span, kind)
    }

    pub(crate) fn alloc_pattern(&mut self, span: Span, kind: LoweredPattern<'_>) -> PatternId {
        self.body_mut().alloc_pattern(span, kind)
    }

    pub(crate) fn alloc_generic_param(
        &mut self,
        record: GenericParam,
        site: DeclarationSite,
    ) -> GenericParamId {
        let id = GenericParamId::new(self.module.headers.generic_params.len());
        self.module.headers.generic_params.push(record);
        self.module.item_sources.generic_params.push(site);
        id
    }

    /// Allocates an authoritative name record for a provisional local.
    pub(crate) fn alloc_local(&mut self, span: Span, name: String) -> LocalId {
        self.body_mut().alloc_local(span, name)
    }

    pub(crate) fn alloc_place(&mut self, span: Span, kind: LoweredPlace<'_>) -> PlaceId {
        self.body_mut().alloc_place(span, kind)
    }

    pub(crate) fn alloc_type(&mut self, span: Span, kind: LoweredType<'_>) -> TypeRefId {
        match self.owner {
            HirOwner::Declaration => {
                self.declaration_types
                    .alloc(self.module.nodes.arena(), span, kind)
            }
            HirOwner::Body(_) => self.body_mut().alloc_type_ref(span, kind),
        }
    }

    /// Allocates a recovery expression with an empty synthetic source range.
    pub(crate) fn missing_expr(&mut self) -> ExprId {
        self.alloc_expr(Span::default(), LoweredExpr::Missing)
    }

    pub(crate) fn missing_pattern(&mut self, slot: &Required<Pattern>) -> PatternId {
        self.alloc_pattern(missing_span(slot), LoweredPattern::Missing)
    }

    pub(crate) fn synthetic_name_place(&mut self, name: &str) -> PlaceId {
        self.alloc_place(Span::default(), LoweredPlace::Name(Path::single(name)))
    }

    pub(crate) fn synthetic_named_type(&mut self, name: &str) -> TypeRefId {
        self.alloc_type(Span::default(), LoweredType::named(name))
    }
}

/// Returns the authored node range, excluding outer trivia owned by syntax layout.
/// Semantic locations and replacement extents must stay within written tokens.
pub(crate) fn syntax_span(node: &impl AstNode) -> Span {
    node.body_span()
}

/// The typed accessor returned no child. Retain the parser's insertion point.
pub(crate) fn missing_span<T>(slot: &Required<T>) -> Span {
    let Required::Missing { at } = slot else {
        unreachable!("present grammar slot has a child");
    };
    Span::new(*at as usize, *at as usize)
}

/// The body's constant-time first/last lexical boundaries, including internal recovery.
pub(crate) fn token_span(node: &impl AstNode) -> Span {
    node.body_span()
}

pub(crate) fn lower_binary_op(kind: AstBinaryOp) -> BinaryOp {
    match kind {
        AstBinaryOp::Add => BinaryOp::Add,
        AstBinaryOp::Subtract => BinaryOp::Sub,
        AstBinaryOp::Multiply => BinaryOp::Mul,
        AstBinaryOp::Divide => BinaryOp::Div,
        AstBinaryOp::Remainder => BinaryOp::Rem,
        AstBinaryOp::BitAnd => BinaryOp::BitAnd,
        AstBinaryOp::BitOr => BinaryOp::BitOr,
        AstBinaryOp::BitXor => BinaryOp::BitXor,
        AstBinaryOp::ShiftLeft => BinaryOp::Shl,
        AstBinaryOp::ShiftRight => BinaryOp::Shr,
        AstBinaryOp::And => BinaryOp::AndAnd,
        AstBinaryOp::Or => BinaryOp::OrOr,
        AstBinaryOp::Equal => BinaryOp::Eq,
        AstBinaryOp::NotEqual => BinaryOp::NotEq,
        AstBinaryOp::IdentityEqual => BinaryOp::IdentityEq,
        AstBinaryOp::IdentityNotEqual => BinaryOp::IdentityNotEq,
        AstBinaryOp::Less => BinaryOp::Lt,
        AstBinaryOp::LessEqual => BinaryOp::Le,
        AstBinaryOp::Greater => BinaryOp::Gt,
        AstBinaryOp::GreaterEqual => BinaryOp::Ge,
    }
}
