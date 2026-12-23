//! Owner-checked structural body access with matching semantic and source facts.

use crate::{
    CheckedAnalysis,
    compile_input::{environment::CheckedEnvironment, program::SourceInputError},
    declarations::AnalysisId,
    resolver::resolved::ResolvedNames,
    semantic::signatures::TypedFunction,
    typeck::table::TypeTable,
};
use kagari_hir::hir::{
    expr::{ClosureParams, ExprKind, ExprView},
    ids::{
        BlockId, BodyOwner, ExprId, HirOwner, LocalId, LoweringId, PatternId, PlaceId, StmtId,
        TypeRefId,
    },
    item::{Module, function::Param},
    nodes::{BodyRoot as HirBodyRoot, HirNodes, Local},
    pattern::PatternView,
    place::PlaceView,
    stmt::{BlockView, StmtView},
};
pub mod bindings;
pub mod facts;
pub mod flow;

use kagari_base::span::Span;

use kagari_source::identity::{FileId, Revision};

/// Identity of a source body in one admitted analysis and lowering.
///
/// The fields form a lookup key, not compilation authority. Fresh source lowering
/// changes the lowering identity even if the declaration keeps the same function slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BodyKey {
    /// Analysis instance that produced the admitted body facts.
    pub analysis: AnalysisId,
    /// Source file of this logical source unit.
    pub file: FileId,
    /// Source revision used by the lowering.
    pub revision: Revision,
    /// Lowering identity that qualifies every node used by this body.
    pub arena: LoweringId,
    /// Function or initializer declaration within that lowering.
    pub owner: BodyOwner,
    /// Nested closure/async expression within that owner, or `None` for its root.
    pub closure: Option<ExprId>,
}

impl BodyKey {
    pub(super) fn for_owner(module: &CheckedAnalysis, owner: BodyOwner) -> Self {
        Self {
            analysis: module.declarations.analysis_id(),
            file: module.lowered.source.id(),
            revision: module.lowered.source.revision(),
            arena: module.lowered.module.nodes.arena(),
            owner,
            closure: None,
        }
    }
}

/// Structural entry of a function or initializer; no execution has occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyRoot {
    /// A declared function's structural block.
    Block(BlockId),
    /// A constant/runtime static initializer or nested callable expression root.
    Expression(ExprId),
}

/// Immutable source nodes, selected facts and origins for one admitted body.
///
/// For `fn add(x: i32) -> i32 { x + 1 }`, the root is its block, whose tail is
/// the addition expression. `expression` borrows that node; `expression_facts`
/// projects its semantic type and any selected operator contract.
/// A callee's member syntax need not itself be a value operation. Elaboration
/// validates the facts required by each operation, not every optional table row.
///
/// IDs from another owner or lowering return `None`, even inside the same module.
/// Source admission selects the declaration root; [`Self::closure`] selects a
/// nested callable without admitting another declaration body. Recovery results
/// cannot create this view.
#[derive(Clone, Copy)]
pub struct CheckedBodyInput<'a> {
    key: BodyKey,
    root: BodyRoot,
    nodes: &'a HirNodes,
    types: &'a TypeTable,
    names: &'a ResolvedNames,
    parameters: &'a [Param],
    module: &'a Module,
    signature: Option<&'a TypedFunction>,
    environment: CheckedEnvironment<'a>,
}

impl<'a> CheckedBodyInput<'a> {
    pub(super) fn new(
        module: &'a CheckedAnalysis,
        owner: BodyOwner,
    ) -> Result<Self, SourceInputError> {
        let key = BodyKey::for_owner(module, owner);
        let nodes = &module.lowered.module.nodes;
        let root = match (owner, nodes.body_root(owner)) {
            (BodyOwner::Function(_), Some(HirBodyRoot::Block(id))) => BodyRoot::Block(id),
            (BodyOwner::Const(_) | BodyOwner::Static(_), Some(HirBodyRoot::Expr(id))) => {
                BodyRoot::Expression(id)
            }
            _ => {
                return Err(SourceInputError::InvalidBody {
                    key,
                    reason: "missing or mismatched declaration body root",
                });
            }
        };
        let body = Self {
            key,
            root,
            nodes,
            module: &module.lowered.module,
            types: module.typed.type_table(),
            names: &module.names,
            parameters: match owner {
                BodyOwner::Function(id) => module
                    .lowered
                    .module
                    .headers
                    .functions
                    .get(id.index())
                    .map(|function| function.params.as_slice())
                    .unwrap_or_default(),
                _ => &[],
            },
            environment: CheckedEnvironment::new(module),
            signature: match owner {
                BodyOwner::Function(id) => module.typed.signatures().function(id),
                _ => None,
            },
        };
        let exists = match root {
            BodyRoot::Block(id) => body.block(id).is_some(),
            BodyRoot::Expression(id) => body.expression(id).is_some(),
        };
        if !exists {
            return Err(SourceInputError::InvalidBody {
                key: body.key,
                reason: "root does not belong to the admitted body",
            });
        }
        Ok(body)
    }

    /// Returns the analysis-qualified source and owner key retained by this input.
    pub fn key(self) -> BodyKey {
        self.key
    }

    /// Returns the function block, initializer or nested callable root to elaborate.
    pub fn root(self) -> BodyRoot {
        self.root
    }

    /// Borrows the exact declaration snapshot used to check this body's facts.
    ///
    /// Elaboration obtains its environment here, rather than accepting a separate
    /// environment that could belong to an older revision of the same module.
    pub fn environment(self) -> CheckedEnvironment<'a> {
        self.environment
    }

    fn owns(self, arena: LoweringId, owner: HirOwner) -> bool {
        arena == self.key.arena && owner == HirOwner::Body(self.key.owner)
    }

    /// Views a block in this body; foreign IDs and absent slots return `None`.
    pub fn block(self, id: BlockId) -> Option<BlockView<'a>> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        Some(self.nodes.try_block(id)?.0)
    }

    /// Decodes a statement from this body; foreign IDs and absent slots return `None`.
    pub fn statement(self, id: StmtId) -> Option<StmtView> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_stmt(id)
    }

    /// Decodes an expression from this body without performing semantic selection.
    pub fn expression(self, id: ExprId) -> Option<ExprView<'a>> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_expr(id)
    }

    /// Decodes an assignment target from this body; evaluation order remains structural.
    pub fn place(self, id: PlaceId) -> Option<PlaceView<'a>> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_place(id)
    }

    /// Decodes a pattern from this body with its binding and alternative structure.
    pub fn pattern(self, id: PatternId) -> Option<PatternView<'a>> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_pattern(id)
    }

    /// Borrows a local record belonging to this body.
    pub fn local(self, id: LocalId) -> Option<Local<'a>> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        Some(self.nodes.try_local(id)?.0)
    }

    /// Returns the source extent of a type written in this body.
    pub fn type_ref_span(self, id: TypeRefId) -> Option<Span> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_type_ref_span(id)
    }

    /// Returns the original source extent of an expression in this body.
    pub fn expression_span(self, id: ExprId) -> Option<Span> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_expr_span(id)
    }

    /// Selects a nested callable root within the existing lowered node storage.
    ///
    /// Closure captures can refer to enclosing bindings with the same allocation
    /// owner. The nested key identifies the callable, while traversal starts at
    /// its own expression root and never enters another named function's nodes.
    pub fn closure(self, id: ExprId) -> Option<Self> {
        let body = match &self.expression(id)?.kind {
            ExprKind::Closure { body, .. } | ExprKind::AsyncBlock { body } => *body,
            _ => return None,
        };
        self.expression(body)?;
        Some(Self {
            key: BodyKey {
                closure: Some(id),
                ..self.key
            },
            root: BodyRoot::Expression(body),
            ..self
        })
    }

    /// Borrows explicitly bound closure parameters; async blocks have no parameters.
    pub fn closure_parameters(self) -> Option<ClosureParams<'a>> {
        let id = self.key.closure?;
        match self.expression(id)?.kind {
            ExprKind::Closure { params, .. } => Some(params),
            ExprKind::AsyncBlock { .. } => Some(ClosureParams::empty(id)),
            _ => None,
        }
    }

    /// Borrows the enclosing declaration signature, including parameters captured by closures.
    pub fn enclosing_signature(self) -> Option<&'a TypedFunction> {
        self.signature
    }

    /// Returns the source extent of a block belonging to this input.
    pub fn block_span(self, id: BlockId) -> Option<Span> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        Some(self.nodes.try_block(id)?.1)
    }

    /// Returns the source extent of a statement belonging to this input.
    pub fn statement_span(self, id: StmtId) -> Option<Span> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_stmt_span(id)
    }

    /// Returns the source extent of a mutation target belonging to this input.
    pub fn place_span(self, id: PlaceId) -> Option<Span> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_place_span(id)
    }

    /// Returns the source extent of a pattern belonging to this input.
    pub fn pattern_span(self, id: PatternId) -> Option<Span> {
        self.owns(id.arena(), id.owner()).then_some(())?;
        self.nodes.try_pattern_span(id)
    }
}
