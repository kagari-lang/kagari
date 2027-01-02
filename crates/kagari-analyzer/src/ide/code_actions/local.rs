//! Exact anchors and independent expression proofs for local edits.

pub(super) mod evaluation;
mod inline;
pub(super) mod semantic;

use self::evaluation::Edge;
use super::{EditPlan, EditTarget, LocalEvidence};
use crate::{
    file::{FileFacts, FileQueries},
    ide::{
        cursor,
        imports::{SourceEdit, conflicts::scope_has_name},
        type_origins::{TypeOrigins, TypeTargets},
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::hir::{
    expr::{
        ExprKind,
        literal::LiteralKind,
        ops::{BinaryOp, PrefixOp},
    },
    ids::{BodyOwner, ExprId, LocalId, StmtId},
    nodes::BodyRoot,
    pattern::PatternKind,
    stmt::StmtKind,
};
use kagari_sema::{
    aggregates::CatalogView,
    db::{ModuleView, ProjectView},
    resolver::resolved::ResolvedName,
    typeck::table::CallTarget,
};
use kagari_source::{identity::FileSpan, literal::numeric_literal_parts, source::SourceFile};
use kagari_syntax::{
    ast::{
        borrow::{Ast, AstNode},
        expr::BlockExpr,
        module::ModuleSyntax,
        stmt::BindingStmt,
        views::{ExprView, StmtView},
        visit::NodeRef,
    },
    parser::ParseLimits,
    token::TokenKind,
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::{
    collections::HashSet,
    hash::{Hash, Hasher},
    iter, mem,
    ops::Range,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Origin(pub(super) FileSpan);

impl Hash for Origin {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.file.hash(state);
        self.0.revision.hash(state);
        self.0.range.start.hash(state);
        self.0.range.end.hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Step {
    Parameter(Range<usize>, Origin, BuiltinType),
    Literal(Range<usize>, BuiltinType),
    Hole(BuiltinType),
    Annotation(TypeOrigins<Origin>),
    /// Direct arithmetic has a single scalar type for its operands and result.
    Direct(Range<usize>, Protocol, BuiltinType),
    Intrinsic {
        site: Range<usize>,
        method: DefinitionId,
        origin: Origin,
        interface: NominalTy,
        receiver: BuiltinType,
        argument: Option<BuiltinType>,
        output: BuiltinType,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Semantics {
    Scalar {
        expression: Vec<Step>,
        destination: Vec<Step>,
    },
    Checked(Box<semantic::Evidence>),
}

struct Change<'a> {
    path: evaluation::Path<'a>,
    value: (ExprView<'a>, ExprId),
    limits: ParseLimits,
    binding: Option<(Origin, Range<usize>, Ty)>,
    edits: Vec<SourceEdit>,
}

fn binding_type(
    facts: FileFacts<'_>,
    local: LocalId,
    initializer: ExprId,
    read: ExprId,
) -> Option<Ty> {
    let table = facts.typed.type_table();
    let ty = table.local_type(local)?;
    (table.expr_type(read)? == ty
        && table.expr_type(initializer)? == ty
        && table.interface_coercion(read).is_none()
        && table.callable_coercion(read).is_none())
    .then_some(ty)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Extract,
    Inline,
}

impl Operation {
    pub(super) fn range(self, text: &str, selection: Span) -> Option<Span> {
        let raw = text.get(selection.start..selection.end)?;
        if self == Self::Inline {
            return Some(selection);
        }
        let left = raw.trim_start();
        let start = selection.end - left.len();
        let len = left.trim_end().len();
        (len != 0).then(|| Span::new(start, start + len))
    }
}

pub(super) struct Site<'a> {
    function: NodeRef<'a>,
    block: Span,
    statement: Option<usize>,
    anchor: NodeRef<'a>,
    declaration: Option<inline::Declaration<'a>>,
    selection: Span,
    limits: ParseLimits,
}

/// Only direct statements and tails of a named callable's root block. Stop
/// before descending into a static, even if its recipe contains a local fn.
pub(super) fn site<'a>(
    module: ModuleView<'_>,
    syntax: &'a ModuleSyntax,
    selection: Span,
    operation: Operation,
    cancel: &CancellationToken,
) -> Result<Option<Site<'a>>, Cancelled> {
    let result = cursor::covering(
        NodeRef::ModuleBody(syntax.body()),
        selection,
        cursor::limits(module),
        cancel,
        |node, limits| {
            let body = match node {
                NodeRef::FnDef(f) => f.body(),
                NodeRef::MethodDef(f) => f.body(),
                NodeRef::StaticDef(_) | NodeRef::ConstDef(_) => None,
                _ => return None,
            };
            Some(body.map(|block| (node, block, limits)))
        },
    )?;
    let Some((function, block, limits)) = result.flatten() else {
        return Ok(None);
    };
    let range = function.body_span();
    for diagnostic in syntax.physical_parse().diagnostics().iter() {
        cancel.check()?;
        if diagnostic
            .span
            .is_none_or(|s| s.start <= range.end && range.start <= s.end)
        {
            return Ok(None);
        }
    }
    let limits = cursor::inside(limits, NodeRef::BlockExpr(block));
    let result = anchor(function, block, selection, operation, limits, cancel);
    cancel.check()?;
    Ok(result)
}

fn anchor<'a>(
    function: NodeRef<'a>,
    block: Ast<'a, BlockExpr>,
    selection: Span,
    operation: Operation,
    limits: ParseLimits,
    cancel: &CancellationToken,
) -> Option<Site<'a>> {
    let selection = match operation {
        Operation::Extract => selection,
        Operation::Inline => inline::name(block, selection)?,
    };
    let mut prior = None;
    let mut last = None;
    let mut statements = block.statements().enumerate();
    let (index, node) = loop {
        cancel.check().ok()?;
        let Some((index, stmt)) = statements.next() else {
            break (None, NodeRef::from(block.tail_expr()?));
        };
        // Both gestures choose the consumer as the evaluation anchor.
        if stmt.body_span().end <= selection.start
            || operation == Operation::Inline
                && matches!(stmt, StmtView::BindingStmt(b) if b.pattern()?.body_span() == selection)
        {
            prior = last;
            last = Some((index, stmt));
            continue;
        }
        match stmt {
            StmtView::BindingStmt(binding) if binding.is_val() => (),
            StmtView::ExprStmt(expr)
                if matches!(
                    expr.expr()?,
                    ExprView::ReturnExpr(_) | ExprView::CallExpr(_)
                ) => {}
            _ => return None,
        }
        break (Some(index), NodeRef::from(stmt));
    };
    let mut span = node.body_span();
    let declaration = match operation {
        Operation::Extract => None,
        Operation::Inline => {
            let (index, StmtView::BindingStmt(binding)) = last? else {
                return None;
            };
            if !binding.is_val() || binding.data().annotation.is_some() {
                return None;
            }
            span.start = binding.body_span().start;
            last = prior;
            Some(inline::Declaration {
                index,
                binding,
                after_block: matches!(prior, Some((_, StmtView::ExprStmt(stmt))) if stmt.data().terminator.is_none()),
            })
        }
    };
    let previous = last.map_or(block.body_span().start.checked_add(1)?, |(_, stmt)| {
        stmt.body_span().end
    });
    let text = block.source().text();
    // A newline does not terminate an expression. Use real delimiters on
    // both sides and leave attached comments with their original statement.
    if span.start > selection.start
        || selection.end > span.end
        || !declaration.as_ref().is_some_and(|d| d.after_block)
            && !text.get(..previous)?.ends_with(['{', ';'])
        || index.is_some() && !text.get(..span.end)?.ends_with(';')
    {
        return None;
    }
    clean_trivia(block, previous, span, index.is_none(), cancel)?;
    Some(Site {
        function,
        block: block.body_span(),
        statement: index,
        anchor: node,
        declaration,
        selection,
        limits,
    })
}

fn clean_trivia(
    block: Ast<'_, BlockExpr>,
    previous: usize,
    span: Span,
    tail: bool,
    cancel: &CancellationToken,
) -> Option<()> {
    let body = NodeRef::BlockExpr(block);
    let first = cursor::first_at_or_after(body, previous);
    for token in body.tokens().skip(first) {
        cancel.check().ok()?;
        let start = token.span().start;
        match token.lexical_kind() {
            TokenKind::LineComment | TokenKind::BlockComment => return None,
            TokenKind::Whitespace => {
                // A tail owns trivia through the closing brace. For statements,
                // only same-line trailing comments attach to the terminator.
                if start >= span.end && !tail && token.text().contains(['\r', '\n']) {
                    break;
                }
            }
            _ if start < span.start => return None,
            kind if start >= span.end => {
                if tail && kind != TokenKind::RBrace {
                    return None;
                }
                break;
            }
            _ => (),
        }
    }
    Some(())
}

fn binding_operand<'a>(
    facts: FileFacts<'_>,
    stmt: StmtId,
    binding: Ast<'a, BindingStmt>,
) -> Option<(LocalId, ExprView<'a>, ExprId)> {
    let hir = &facts.lowered.module;
    let StmtKind::Binding {
        pattern,
        initializer,
        else_block: None,
        ..
    } = hir.stmt(stmt).kind
    else {
        return None;
    };
    let PatternKind::Name { local } = hir.pattern(pattern).kind else {
        return None;
    };
    if binding.pattern()?.body_span() != hir.local_span(local)
        || facts.names.pattern_constructor(pattern).is_some()
    {
        return None;
    }
    facts.names.binding(&ResolvedName::Local(local))?;
    Some((local, binding.initializer()?, initializer))
}

impl<'a> Site<'a> {
    /// Lowering erases parentheses, but preserves statement ordinals and child
    /// positions. Never select a HIR node merely because its range overlaps.
    fn operand(&self, facts: FileFacts<'_>, owner: BodyOwner) -> Option<(ExprView<'a>, ExprId)> {
        let hir = &facts.lowered.module;
        let BodyRoot::Block(id) = hir.nodes.body_root(owner)? else {
            return None;
        };
        if hir.block_span(id) != self.block {
            return None;
        }
        let block = hir.block(id);
        let (expr, id) = if let Some(index) = self.statement {
            let stmt = block.statements().nth(index)?;
            if hir.stmt_span(stmt) != self.anchor.body_span() {
                return None;
            }
            if let NodeRef::BindingStmt(binding) = self.anchor {
                let (_, expr, id) = binding_operand(facts, stmt, binding)?;
                return Some((expr, id));
            }
            let (NodeRef::ExprStmt(stmt), StmtKind::Expr(id)) = (self.anchor, hir.stmt(stmt).kind)
            else {
                return None;
            };
            (stmt.expr()?, id)
        } else {
            (self.anchor.expression()?, block.tail_expr()?)
        };
        if let ExprView::ReturnExpr(ret) = expr {
            let ExprKind::Return(Some(value)) = hir.expr(id).kind else {
                return None;
            };
            return Some((ret.expr()?, value));
        }
        Some((expr, id))
    }

    pub(super) fn plan(
        &self,
        view: &ProjectView,
        file: &FileQueries<'_>,
        source: &SourceFile,
        selection: Span,
        cancel: &CancellationToken,
    ) -> Option<EditPlan> {
        let owner @ BodyOwner::Function(function) = file.body_owner()? else {
            return None;
        };
        let facts = file.facts();
        if !facts.typed.body(owner)?.is_valid() {
            return None;
        }
        let consumer = self.operand(facts, owner)?;
        let at = self.anchor.body_span();
        let change = if let Some(declaration) = &self.declaration {
            declaration.plan(self, facts, owner, consumer, cancel)?
        } else {
            let path = evaluation::path(
                facts,
                consumer,
                self.selection,
                Operation::Extract,
                self.limits,
                cancel,
            )?;
            let generics = &facts.typed.signatures().function(function)?.generic_params;
            let name = self.fresh_name(
                file.module,
                generics.iter().map(|p| p.name.as_str()),
                cancel,
            )?;
            Change {
                value: (path.expr, path.id),
                path,
                limits: self.limits,
                binding: None,
                edits: edits(source.text(), at.start, self.selection, name)?,
            }
        };
        let mut semantics = change
            .scalar(facts, consumer, self.limits, cancel)
            .or_else(|| {
                semantic::checked(view, file, self, &change, cancel)
                    .map(|e| Semantics::Checked(Box::new(e)))
            })?;
        // Scalar steps have no written type operands, but the receiving val
        // can name an alias even when its checked type is a builtin.
        if let Semantics::Scalar { destination, .. } = &mut semantics
            && let NodeRef::BindingStmt(binding) = self.anchor
            && binding.data().annotation.is_some()
        {
            let mut targets = TypeTargets::new(cancel);
            targets.within(file, at)?;
            let sources = targets.origins(view, Origin)?;
            if !sources.is_empty() {
                destination.push(Step::Annotation(sources));
            }
        }
        let expression = change.value.0.body_span();
        let evidence = LocalEvidence {
            selection: Origin(source.span(selection)?),
            expression: expression.start..expression.end,
            anchor: at.start..at.end,
            path: change.path.edges,
            binding: change.binding,
            semantics,
        };

        Some(EditPlan {
            title: if self.declaration.is_some() {
                "Inline variable"
            } else {
                "Extract variable"
            }
            .into(),
            edits: change.edits,
            target: Some(EditTarget::Local(Box::new(evidence))),
        })
    }

    fn fresh_name<'b>(
        &self,
        module: ModuleView<'b>,
        generics: impl Iterator<Item = &'b str>,
        cancel: &CancellationToken,
    ) -> Option<String> {
        // At the root block all lexical names are written in this callable.
        // Include later patterns, nested scopes and interpolation identifiers.
        let mut taken = HashSet::new();
        for token in self.function.tokens() {
            cancel.check().ok()?;
            if token.lexical_kind() == TokenKind::Ident && token.text().starts_with("extracted") {
                taken.insert(token.text());
            }
        }
        let names = module.names();
        for name in names.catalog.scope_spellings(&names.items).chain(generics) {
            cancel.check().ok()?;
            if name.starts_with("extracted") {
                taken.insert(name);
            }
        }
        let mut name = String::from("extracted");
        let mut suffix = 0usize;
        while taken.contains(name.as_str()) || scope_has_name(module, &name) {
            cancel.check().ok()?;
            suffix = suffix.checked_add(1)?;
            name = format!("extracted{suffix}");
        }
        Some(name)
    }
}

fn edits(text: &str, at: usize, span: Span, mut name: String) -> Option<Vec<SourceEdit>> {
    let prefix = text.get(..at)?;
    let separator = match prefix.rsplit_once('\n') {
        Some((before, indent)) if indent.trim().is_empty() => {
            let nl = if before.ends_with('\r') { "\r\n" } else { "\n" };
            format!("{nl}{indent}")
        }
        _ => " ".into(),
    };
    let value = text.get(span.start..span.end)?;
    let mut binding = format!("val {name} = {value};{separator}");
    if at == span.start {
        binding.push_str(&name);
        return Some(vec![SourceEdit {
            span,
            text: binding,
        }]);
    }
    // The only word immediately preceding an admitted expression is `return`.
    if text.get(at..span.start)?.ends_with("return") {
        name.insert(0, ' ');
    }
    Some(vec![
        SourceEdit {
            span: Span::new(at, at),
            text: binding,
        },
        SourceEdit { span, text: name },
    ])
}

impl Change<'_> {
    // Keep the allocation-light proof for fixed-width arithmetic. Check the
    // entire consumer, not just the ancestors: a sibling can select a different
    // generic application in another owner even when the edit text agrees.
    fn scalar(
        &self,
        facts: FileFacts<'_>,
        consumer: (ExprView<'_>, ExprId),
        limits: ParseLimits,
        cancel: &CancellationToken,
    ) -> Option<Semantics> {
        if self.path.limits.max_tree_depth < 6
            || self.path.edges.iter().any(|edge| *edge != Edge::Left)
        {
            return None;
        }
        let mut proof = Proof {
            facts,
            catalog: facts.aggregates.scope(cancel).ok()?,
            intrinsic: HashSet::new(),
            cancel,
            steps: Vec::new(),
        };
        proof.independent(consumer.0, consumer.1, limits, Some(self.path.id))?;
        let destination = mem::take(&mut proof.steps);
        proof.independent(self.value.0, self.value.1, self.limits, None)?;
        Some(Semantics::Scalar {
            expression: proof.steps,
            destination,
        })
    }
}

struct Proof<'a> {
    facts: FileFacts<'a>,
    catalog: CatalogView<'a>,
    // Only this proof's immutable catalog establishes exclusivity. The applied
    // interface includes the declaration, arguments and associated outputs.
    intrinsic: HashSet<(BuiltinType, NominalTy)>,
    cancel: &'a CancellationToken,
    steps: Vec<Step>,
}

impl Proof<'_> {
    fn independent(
        &mut self,
        expr: ExprView<'_>,
        id: ExprId,
        limits: ParseLimits,
        hole: Option<ExprId>,
    ) -> Option<()> {
        // Extraction moves to block depth; inline must also fit inside the
        // retained parent path. Reserve enough space for a terminal name.
        let mut pending = vec![(expr, id, limits)];
        while let Some((expr, id, limits)) = pending.pop() {
            self.cancel.check().ok()?;
            let limits = cursor::inside(limits, expr.into());
            if limits.max_nesting == 0 || limits.max_tree_depth < 6 {
                return None;
            }
            if let ExprView::ParenExpr(paren) = expr {
                pending.push((paren.expr()?, id, limits));
                continue;
            }
            if Some(id) == hole {
                self.steps.push(Step::Hole(self.scalar(id)?));
                continue;
            }
            let hir = &self.facts.lowered.module;
            let span = hir.expr_span(id);
            if span != expr.body_span() {
                return None;
            }
            let range = span.start..span.end;
            match (expr, hir.expr(id).kind) {
                (ExprView::BinaryExpr(binary), ExprKind::Binary { .. }) => {
                    let (lhs, rhs) = self.binary(id)?;
                    pending.push((binary.rhs()?, rhs, limits));
                    pending.push((binary.lhs()?, lhs, limits));
                }
                (
                    ExprView::PrefixExpr(prefix),
                    ExprKind::Prefix {
                        op: PrefixOp::Neg,
                        expr,
                    },
                ) if hole.is_none() => {
                    self.operator(id, expr, None)?;
                    pending.push((prefix.expr()?, expr, limits));
                }
                (ExprView::PathExpr(_), ExprKind::Name { .. }) => {
                    let ResolvedName::Param(param) = self.facts.names.expr_resolution(id)? else {
                        return None;
                    };
                    let ty = self.scalar(id)?;
                    if self.facts.typed.signatures().parameter(param)?.ty != Ty::builtin(ty) {
                        return None;
                    }
                    let origin = self
                        .facts
                        .lowered
                        .source
                        .span(hir.parameter_site(param).name?)?;
                    self.steps.push(Step::Parameter(range, Origin(origin), ty));
                }
                (ExprView::Literal(_), ExprKind::Literal(literal)) => {
                    match literal.kind {
                        LiteralKind::Number | LiteralKind::Float => {
                            numeric_literal_parts(&literal.text).1?;
                        }
                        LiteralKind::Bool | LiteralKind::Char | LiteralKind::Byte(_) => (),
                        LiteralKind::String => return None,
                    }
                    self.steps.push(Step::Literal(range, self.scalar(id)?));
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn scalar(&self, id: ExprId) -> Option<BuiltinType> {
        let table = self.facts.typed.type_table();
        if table.interface_coercion(id).is_some() || table.callable_coercion(id).is_some() {
            return None;
        }
        match table.expr_type(id)?.kind() {
            TyKind::Builtin(ty)
                if ty.number_type().is_some()
                    || matches!(ty, BuiltinType::Bool | BuiltinType::Char) =>
            {
                Some(*ty)
            }
            _ => None,
        }
    }

    fn binary(&mut self, id: ExprId) -> Option<(ExprId, ExprId)> {
        let hir = &self.facts.lowered.module;
        let ExprKind::Binary {
            lhs,
            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem,
            rhs,
        } = hir.expr(id).kind
        else {
            return None;
        };
        self.operator(id, lhs, Some(rhs))?;
        Some((lhs, rhs))
    }

    fn operator(&mut self, id: ExprId, lhs: ExprId, rhs: Option<ExprId>) -> Option<()> {
        let hir = &self.facts.lowered.module;
        let span = hir.expr_span(id);
        let Some(call) = self.facts.typed.type_table().call_resolution(id) else {
            let (operation, scalar) =
                self.facts
                    .typed
                    .direct_arithmetic(&hir.nodes, &self.catalog, id)?;
            self.steps
                .push(Step::Direct(span.start..span.end, operation, scalar));
            return Some(());
        };
        let receiver = self.scalar(lhs)?;
        let argument = match rhs {
            Some(rhs) => Some(self.scalar(rhs)?),
            None => None,
        };
        let output = self.scalar(id)?;
        let CallTarget::TraitMethod { method, interface } = call.target else {
            return None;
        };
        let signature = call.signature?;
        if call.receiver != Some(lhs)
            || !call.type_arguments.is_empty()
            || !signature
                .params
                .iter()
                .cloned()
                .eq(iter::once(receiver).chain(argument).map(Ty::builtin))
            || signature.return_type != Ty::builtin(output)
        {
            return None;
        }
        let application = (receiver, interface);
        if !self.intrinsic.contains(&application) {
            let receiver = Ty::builtin(receiver);
            if !self
                .catalog
                .exclusively_intrinsic(&application.1, &receiver, self.cancel)
            {
                return None;
            }
            self.intrinsic.insert(application.clone());
        }
        let (_, interface) = application;
        let origin = self.catalog.trait_method(&method)?.declaration.origin;
        self.steps.push(Step::Intrinsic {
            site: span.start..span.end,
            method,
            origin: Origin(origin),
            interface,
            receiver,
            argument,
            output,
        });
        Some(())
    }
}
