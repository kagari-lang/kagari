//! Compare corresponding branches, not just the inferred type of the join.

use super::{Evidence, Operation, Request};
use crate::{
    file::{FileQueries, SelectedBody},
    ide::{
        code_actions::{
            EditPlan,
            local::{
                Origin,
                semantic::{Fragment, Proof},
            },
            recheck,
        },
        imports::SourceEdit,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{definition::DefinitionId, references::DefinitionReferences},
    span::Span,
};
use kagari_hir::hir::{
    expr::{
        Condition, ExprKind,
        ops::{BinaryOp, PrefixOp},
    },
    ids::{BlockId, BodyOwner, ExprId, PatternId},
    pattern::{PatternBound, PatternKind},
    place::PlaceKind,
    stmt::StmtKind,
};
use kagari_sema::{
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::table::{CallTarget, ResolvedTypeTarget},
};
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        views::{ConditionView, ExprView},
        visit::NodeRef,
    },
    token::TokenKind,
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    collections::BTreeSet,
    mem::{Discriminant, discriminant},
    ops::Range,
    slice,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::ide::code_actions) struct Checked {
    // The enclosing name is in the physical file and revision of the selection.
    owner: Range<usize>,
    result: Ty,
    condition: Fragment,
    pattern: Vec<PatternFact>,
    branches: [Block; 2],
    origins: Vec<Option<Origin>>,
    type_sources: Vec<(DefinitionId, Option<Origin>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Block {
    statements: Vec<Statement>,
    tail: Option<Fragment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Statement {
    Expression(Fragment),
    Binding(Vec<PatternFact>, bool, Fragment),
    Assignment(Range<usize>, Ty, Fragment),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PatternFact {
    ty: Ty,
    constructor: Option<DefinitionId>,
    fields: Vec<DefinitionId>,
    binding: Option<(Range<usize>, Ty)>,
}

struct Site {
    span: Span,
    operand: Span,
    pattern: Option<Span>,
    blocks: [Span; 2],
    operator: Option<Span>,
}

impl Site {
    fn select(request: &Request<'_>, operation: Operation) -> Option<Self> {
        let syntax = request.module.syntax();
        let selection = request.selection;
        let mut node = NodeRef::ModuleBody(syntax.body());
        let mut chained = false;
        loop {
            request.cancel.check().ok()?;
            let span = node.body_span();
            let mut next_chained = None;
            if let NodeRef::IfExpr(branch) = node {
                let first = branch.then_branch()?.body_span();
                if selection == span || selection.end <= first.start {
                    if chained {
                        return None;
                    }
                    let ExprView::BlockExpr(other) = branch.else_branch()? else {
                        return None;
                    };
                    let (expr, pattern) = match (operation, branch.condition()?) {
                        (Operation::Invert, ConditionView::Expression(expr)) => (expr, None),
                        (Operation::Match, ConditionView::Binding(binding)) => {
                            (binding.initializer()?, Some(binding.pattern()?.body_span()))
                        }
                        _ => return None,
                    };
                    let operand = expr.body_span();
                    let blocks = [first, other.body_span()];
                    // Do not discard comments or attach them to the opposite branch.
                    for token in node.tokens() {
                        request.cancel.check().ok()?;
                        if matches!(
                            token.lexical_kind(),
                            TokenKind::LineComment | TokenKind::BlockComment
                        ) && ![operand, blocks[0], blocks[1]]
                            .into_iter()
                            .chain(pattern)
                            .any(|part| contains(part, token.span()))
                        {
                            return None;
                        }
                    }
                    let operator = if let ExprView::BinaryExpr(binary) = expr {
                        let gap = Span::new(
                            binary.lhs()?.body_span().end,
                            binary.rhs()?.body_span().start,
                        );
                        NodeRef::BinaryExpr(binary)
                            .tokens()
                            .find(|t| contains(gap, t.span()) && !t.lexical_kind().is_trivia())
                            .map(|t| t.span())
                    } else {
                        None
                    };
                    return Some(Self {
                        span,
                        operand,
                        pattern,
                        blocks,
                        operator,
                    });
                }
                if let Some(ExprView::IfExpr(child)) = branch.else_branch() {
                    next_chained = Some(child.body_span());
                }
            }
            node = node
                .children()
                .find(|child| contains(child.body_span(), selection))?;
            chained = next_chained == Some(node.body_span());
        }
    }
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

/// Even identical `!(...)` edits can use the direct boolean operation or
/// the installed language trait. Never retain the draft's provider revision.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::ide::code_actions) enum Inversion {
    Compare(Discriminant<BinaryOp>),
    BuiltinNot,
    IntrinsicNot(DefinitionId, Origin),
}

#[derive(Clone, Copy)]
enum Change {
    Match,
    Negate,
    Compare(BinaryOp, BinaryOp, &'static str),
}

impl Change {
    fn choose(
        file: &FileQueries<'_>,
        site: &Site,
        value: ExprId,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        if site.pattern.is_some() {
            return Some(Self::Match);
        }
        let facts = file.facts();
        let table = facts.typed.type_table();
        if table.expr_type(value)? != Ty::builtin(BuiltinType::Bool) {
            return None;
        }
        let ExprKind::Binary { lhs, op, rhs } = facts.lowered.module.expr(value).kind else {
            return Some(Self::Negate);
        };
        if site.operator.is_none() {
            return Some(Self::Negate);
        }
        let (inverse, text) = match op {
            BinaryOp::Eq => (BinaryOp::NotEq, "!="),
            BinaryOp::NotEq => (BinaryOp::Eq, "=="),
            BinaryOp::IdentityEq => (BinaryOp::IdentityNotEq, "!=="),
            BinaryOp::IdentityNotEq => (BinaryOp::IdentityEq, "==="),
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                // A partial order may be unordered. Negate its boolean result unless
                // both operands and the dispatch prove the integer intrinsic.
                let left = table.expr_type(lhs)?;
                if !matches!(left.kind(), TyKind::Builtin(ty) if ty.integer_layout().is_some())
                    || table.expr_type(rhs)? != left
                    || !intrinsic(file, value, lhs, cancel)
                {
                    return Some(Self::Negate);
                }
                match op {
                    BinaryOp::Lt => (BinaryOp::Ge, ">="),
                    BinaryOp::Le => (BinaryOp::Gt, ">"),
                    BinaryOp::Gt => (BinaryOp::Le, "<="),
                    _ => (BinaryOp::Lt, "<"),
                }
            }
            _ => return Some(Self::Negate),
        };
        Some(Self::Compare(op, inverse, text))
    }

    fn render(self, request: &Request<'_>, site: &Site) -> Option<SourceEdit> {
        let value = request.text(site.operand)?;
        let [first, second] = site.blocks;
        let yes = request.text(first)?;
        let no = request.text(second)?;
        let text = if matches!(self, Self::Match) {
            let (nl, indent) = request.layout(site.span.start);
            let step = if indent.contains('\t') { "\t" } else { "    " };
            let pattern = request.text(site.pattern?)?;
            format!(
                "match {value} {{{nl}{indent}{step}{pattern} => {yes},{nl}{indent}{step}_ => {no},{nl}{indent}}}"
            )
        } else {
            let mut condition = match self {
                Self::Compare(_, _, replacement) => {
                    let operator = site.operator?;
                    let mut result = value.to_owned();
                    result.replace_range(
                        operator.start - site.operand.start..operator.end - site.operand.start,
                        replacement,
                    );
                    result
                }
                _ => format!("!({value})"),
            };
            condition.push_str(request.text(Span::new(site.operand.end, first.start))?);
            let between = request.text(Span::new(first.end, second.start))?;
            format!("if {condition}{no}{between}{yes}")
        };
        Some(SourceEdit {
            span: site.span,
            text,
        })
    }
}

fn intrinsic(
    file: &FileQueries<'_>,
    id: ExprId,
    receiver: ExprId,
    cancel: &CancellationToken,
) -> bool {
    let facts = file.facts();
    let table = facts.typed.type_table();
    let Some(call) = table.call_resolution(id) else {
        // In scopes without core::ops::Not, Sema checks !bool directly.
        return matches!(
            facts.lowered.module.expr(id).kind,
            ExprKind::Prefix {
                op: PrefixOp::Not,
                ..
            }
        ) && facts
            .aggregates
            .scope(cancel)
            .is_ok_and(|catalog| catalog.language_trait(Protocol::Not).is_none());
    };
    let CallTarget::TraitMethod { interface, .. } = call.target else {
        return false;
    };
    call.receiver == Some(receiver)
        && table.expr_type(receiver).is_some_and(|ty| {
            facts
                .aggregates
                .scope(cancel)
                .is_ok_and(|catalog| catalog.exclusively_intrinsic(&interface, &ty, cancel))
        })
}

pub(super) fn plan(request: &Request<'_>, operation: Operation) -> Option<EditPlan> {
    let site = Site::select(request, operation)?;
    if !request.valid() {
        return None;
    }
    let at = site.span.start;
    let cancel = request.cancel;
    let body = SelectedBody::at(request.module, at, cancel).ok()??;
    let file = body.queries(cancel);
    let original = Parts::find(&file, site.span, false, cancel)?;
    let change = Change::choose(&file, &site, original.value, cancel)?;
    let (owner, mut before) = original.capture(&file, &site, change, false, cancel)?;
    let edit = change.render(request, &site)?;
    let physical = request.source.id();
    let draft = recheck::edited(request.view, physical, slice::from_ref(&edit), cancel)?;
    let edited = recheck::body(&draft, physical, at, cancel)?;
    let updated = edited.queries(cancel);
    let after = Parts::find(
        &updated,
        Span::new(at, at + edit.text.len()),
        matches!(change, Change::Match),
        cancel,
    )?;
    let rewritten_condition = after.value;
    // A draft must stay in the exact same function. Two manifests can project
    // that physical function into different packages; only the enclosing ID
    // is view-local, not the declarations selected by the rewritten code.
    let (draft_owner, checked) = after.capture(&updated, &site, change, true, cancel)?;
    if owner != draft_owner || before != checked {
        return None;
    }
    before.origins(request, &file, site.span)?;
    let evidence = match change {
        Change::Match => Evidence::Match(before),
        Change::Compare(_, inverse, _) => {
            Evidence::Invert(before, Inversion::Compare(discriminant(&inverse)))
        }
        Change::Negate => {
            let table = updated.facts().typed.type_table();
            let inversion = if let Some(call) = table.call_resolution(rewritten_condition) {
                let CallTarget::TraitMethod { method, .. } = call.target else {
                    return None;
                };
                let catalog = file.facts().aggregates.scope(cancel).ok()?;
                let origin = catalog.trait_method(&method)?.declaration.origin;
                Inversion::IntrinsicNot(method, Origin(origin))
            } else {
                Inversion::BuiltinNot
            };
            Evidence::Invert(before, inversion)
        }
    };
    request.finish(site.span, edit, evidence)
}

struct Parts {
    root: ExprId,
    value: ExprId,
    pattern: Option<PatternId>,
    blocks: [BlockId; 2],
}

impl Parts {
    fn find(
        file: &FileQueries<'_>,
        span: Span,
        converted: bool,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        let facts = file.facts();
        let owner = file.body_owner()?;
        if !facts.typed.body(owner)?.is_valid() {
            return None;
        }
        let hir = &facts.lowered.module;
        let root = hir
            .nodes
            .body_expression_sites(owner)
            .find(|(_, range)| cancel.check().is_ok() && *range == span)?
            .0;
        let block = |expr| {
            let table = facts.typed.type_table();
            if table.interface_coercion(expr).is_some() || table.callable_coercion(expr).is_some() {
                return None;
            }
            let ExprKind::Block(id) = hir.expr(expr).kind else {
                return None;
            };
            Some(id)
        };
        match hir.expr(root).kind {
            ExprKind::If {
                condition,
                then_branch,
                else_branch: Some(other),
            } if !converted => {
                let pattern = match condition {
                    Condition::Expr(_) => None,
                    Condition::Binding { pattern, .. } => Some(pattern),
                };
                Some(Self {
                    root,
                    value: condition.value(),
                    pattern,
                    blocks: [then_branch, block(other)?],
                })
            }
            ExprKind::Match { scrutinee, arms } if converted => {
                let mut arms = arms.iter();
                let first = arms.next()?;
                let second = arms.next()?;
                if first.guard.is_some()
                    || second.guard.is_some()
                    || arms.next().is_some()
                    || !matches!(hir.pattern(second.pattern).kind, PatternKind::Wildcard)
                {
                    return None;
                }
                Some(Self {
                    root,
                    value: scrutinee,
                    pattern: Some(first.pattern),
                    blocks: [block(first.expr)?, block(second.expr)?],
                })
            }
            _ => None,
        }
    }

    fn capture<'a>(
        mut self,
        file: &FileQueries<'a>,
        site: &Site,
        change: Change,
        edited: bool,
        cancel: &CancellationToken,
    ) -> Option<(&'a DefinitionId, Checked)> {
        let facts = file.facts();
        let owner @ BodyOwner::Function(function) = file.body_owner()? else {
            return None;
        };
        let declaration = facts
            .declarations
            .target(ResolvedName::Function(function))?;
        let DeclarationId::Definition(id) = &declaration.id else {
            return None;
        };
        let name = declaration.origin.range;
        if declaration.origin != file.module.source().span(name)? || name.end > site.span.start {
            return None;
        }
        let hir = &facts.lowered.module;
        let table = facts.typed.type_table();
        let result = table.expr_type(self.root)?;
        if result.is_unresolved()
            || table.interface_coercion(self.root).is_some()
            || table.callable_coercion(self.root).is_some()
            || self.pattern.is_some() != site.pattern.is_some()
        {
            return None;
        }
        if edited && !matches!(change, Change::Match) {
            self.blocks.swap(0, 1);
            if matches!(change, Change::Negate) {
                let ExprKind::Prefix {
                    op: PrefixOp::Not,
                    expr,
                } = hir.expr(self.value).kind
                else {
                    return None;
                };
                if table.expr_type(expr)? != Ty::builtin(BuiltinType::Bool)
                    || !intrinsic(file, self.value, expr, cancel)
                {
                    return None;
                }
                self.value = expr;
            }
        }
        let mut map = Vec::new();
        for (id, original) in self.blocks.into_iter().zip(site.blocks) {
            let span = hir.block_span(id);
            if (!edited && span != original)
                || span.end - span.start != original.end - original.start
            {
                return None;
            }
            map.push((span, original.start));
        }
        if let (Some(id), Some(original)) = (self.pattern, site.pattern) {
            let span = hir.pattern_span(id);
            if (!edited && span != original)
                || span.end - span.start != original.end - original.start
            {
                return None;
            }
            map.push((span, original.start));
        }
        let mut capture = Capture {
            file,
            proof: Proof::new(file, owner, cancel)?,
            map,
            start: site.span.start,
            cancel,
        };
        let mut condition = capture.expression(self.value)?;
        if let Change::Compare(original, inverse, _) = change {
            let ExprKind::Binary { op, .. } = hir.expr(self.value).kind else {
                return None;
            };
            if op != if edited { inverse } else { original } {
                return None;
            }
            condition.comparison(original)?;
        }
        let pattern = if let Some(id) = self.pattern {
            capture.pattern(id)?
        } else {
            Vec::new()
        };
        Some((
            id,
            Checked {
                owner: name.start..name.end,
                result,
                condition,
                pattern,
                branches: [
                    capture.block(self.blocks[0])?,
                    capture.block(self.blocks[1])?,
                ],
                origins: Vec::new(),
                type_sources: Vec::new(),
            },
        ))
    }
}

struct Capture<'a, 'view> {
    file: &'a FileQueries<'view>,
    proof: Proof<'a>,
    map: Vec<(Span, usize)>,
    start: usize,
    cancel: &'a CancellationToken,
}

impl Capture<'_, '_> {
    fn original(&self, range: &Range<usize>) -> Option<Range<usize>> {
        if range.end <= self.start {
            return Some(range.clone());
        }
        let (span, base) = self
            .map
            .iter()
            .find(|(span, _)| contains(*span, Span::new(range.start, range.end)))?;
        Some(base + (range.start - span.start)..base + (range.end - span.start))
    }

    fn expression(&mut self, id: ExprId) -> Option<Fragment> {
        let mut fragment = self.proof.copied(id)?;
        fragment.relocate(|range| self.original(range))?;
        Some(fragment)
    }

    fn block(&mut self, id: BlockId) -> Option<Block> {
        let facts = self.file.facts();
        let hir = &facts.lowered.module;
        let block = hir.block(id);
        let mut statements = Vec::new();
        for stmt in block.statements() {
            self.cancel.check().ok()?;
            statements.push(match hir.stmt(stmt).kind {
                StmtKind::Expr(id) => Statement::Expression(self.expression(id)?),
                StmtKind::Binding {
                    pattern,
                    writeability,
                    initializer,
                    else_block: None,
                    ..
                } => Statement::Binding(
                    self.pattern(pattern)?,
                    writeability.is_val(),
                    self.expression(initializer)?,
                ),
                StmtKind::Assign {
                    target,
                    value,
                    op: None,
                } if matches!(hir.nodes.place(target).kind, PlaceKind::Name(_)) => {
                    let name @ (ResolvedName::Local(_) | ResolvedName::Param(_)) =
                        facts.names.place_resolution(target)?
                    else {
                        return None;
                    };
                    let range = facts.declarations.target(name)?.origin.range;
                    Statement::Assignment(
                        self.original(&(range.start..range.end))?,
                        facts.typed.type_table().place_type(target)?,
                        self.expression(value)?,
                    )
                }
                _ => return None,
            });
        }
        let tail = match block.tail_expr() {
            Some(id) => Some(self.expression(id)?),
            None => None,
        };
        Some(Block { statements, tail })
    }

    fn pattern(&self, root: PatternId) -> Option<Vec<PatternFact>> {
        let facts = self.file.facts();
        let hir = &facts.lowered.module;
        let table = facts.typed.type_table();
        let mut pending = vec![root];
        let mut result = Vec::new();
        while let Some(id) = pending.pop() {
            self.cancel.check().ok()?;
            let ty = table.pattern_type(id)?.clone();
            if ty.is_unresolved() {
                return None;
            }
            let mut constructor = table.pattern_variant(id).cloned();
            if let Some(name) = facts.names.pattern_constructor(id) {
                constructor = Some(match name {
                    ResolvedName::UnitConstructor(id) | ResolvedName::Definition(id) => id.clone(),
                    name => facts.declarations.definition(name.clone())?.clone(),
                });
            }
            let mut binding = None;
            match hir.pattern(id).kind {
                PatternKind::Missing | PatternKind::Or(_) => return None,
                PatternKind::Name { local } if constructor.is_none() => {
                    let span = hir.nodes.local_span(local);
                    binding = Some((
                        self.original(&(span.start..span.end))?,
                        table.local_type(local)?,
                    ));
                }
                PatternKind::Tuple(fields) | PatternKind::EnumVariant { fields, .. } => {
                    pending.extend(fields.elements.iter().rev())
                }
                PatternKind::Struct { fields, .. } => {
                    pending.extend(fields.iter().map(|f| f.pattern))
                }
                PatternKind::Range {
                    start: PatternBound::Literal(_),
                    end: PatternBound::Literal(_),
                    ..
                }
                | PatternKind::Name { .. }
                | PatternKind::Literal(_)
                | PatternKind::Wildcard => (),
                PatternKind::Range { .. } => return None,
            }
            result.push(PatternFact {
                ty,
                constructor,
                fields: table.pattern_fields(id).unwrap_or_default().to_vec(),
                binding,
            });
        }
        Some(result)
    }
}

impl Checked {
    fn origins(&mut self, request: &Request<'_>, file: &FileQueries<'_>, site: Span) -> Option<()> {
        let view = request.view;
        let origin = |id: &DefinitionId| {
            view.declaration(&DeclarationId::Definition(id.clone()))
                .map(|d| Origin(d.origin))
        };
        // A shared signature can mention a provider without calling it. Keep
        // physical targets for both normalized types and erased written aliases.
        let mut targets = BTreeSet::new();
        let facts = file.facts();
        for (id, span) in facts
            .lowered
            .module
            .nodes
            .body_type_ref_sites(file.body_owner()?)
        {
            request.cancel.check().ok()?;
            if contains(site, span)
                && let Some(
                    ResolvedTypeTarget::Source(target) | ResolvedTypeTarget::AssociatedType(target),
                ) = &facts.typed.type_table().type_ref(id)?.target
            {
                targets.insert(target.clone());
            }
        }
        let mut remember = |ty: &Ty| {
            ty.visit_definition_ids(
                &mut |id| {
                    targets.insert(id.clone());
                    Ok(())
                },
                request.cancel,
            )
            .ok()
        };
        remember(&self.result)?;
        for ty in self.condition.types() {
            remember(ty)?;
        }

        self.condition
            .origins(view, &mut self.origins, request.cancel)?;
        let mut patterns = vec![&self.pattern];
        for block in &self.branches {
            for statement in &block.statements {
                let fragment = match statement {
                    Statement::Expression(value) | Statement::Assignment(_, _, value) => value,
                    Statement::Binding(pattern, _, value) => {
                        patterns.push(pattern);
                        value
                    }
                };
                for ty in fragment.types() {
                    remember(ty)?;
                }
                fragment.origins(view, &mut self.origins, request.cancel)?;
            }
            if let Some(tail) = &block.tail {
                for ty in tail.types() {
                    remember(ty)?;
                }
                tail.origins(view, &mut self.origins, request.cancel)?;
            }
        }
        for fact in patterns.into_iter().flatten() {
            remember(&fact.ty)?;
            self.origins
                .extend(fact.constructor.iter().chain(&fact.fields).map(origin));
        }
        self.type_sources = targets
            .into_iter()
            .map(|id| {
                let location = origin(&id);
                (id, location)
            })
            .collect();
        Some(())
    }
}
