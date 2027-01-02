//! Project a checked operand into evidence comparable across independent lowerings.

use super::{
    Boundary,
    syntax::{Recovery, Site},
};
use crate::{
    file::{FileFacts, FileQueries},
    ide::type_origins::{TypeOrigins, TypeTargets},
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::hir::{
    expr::{Condition, ExprKind},
    ids::{BodyOwner, ExprId},
    nodes::BodySourceKind,
    pattern::PatternKind,
    stmt::StmtKind,
};
use kagari_sema::{
    aggregates::{CatalogView, implementations::ImplementationSearchLimits},
    db::ProjectView,
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::{
        diagnostics::BodyAnchor,
        table::{CallTarget, ResolvedCall, ResolvedTypeRef},
    },
};
use kagari_source::{
    diagnostic::{DiagnosticKind, Severity},
    identity::FileSpan,
};
use kagari_types::ty::Ty;
use std::{convert::identity, iter};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Evidence {
    values: Vec<(Span, Ty)>,
    references: Vec<(Span, Target)>,
    calls: Vec<(Span, ResolvedCall<Span, DefinitionId>)>,
    types: Vec<(Span, ResolvedTypeRef)>,
    construction: Vec<CollectionDispatch>,
    type_sources: TypeOrigins<FileSpan>,
    pub(super) return_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CollectionDispatch {
    site: Span,
    implementation: DefinitionId,
    origin: FileSpan,
    arguments: Vec<Ty>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Binding(FileSpan),
    Definition(DefinitionId, Option<FileSpan>),
}

pub(super) fn checked(
    view: &ProjectView,
    file: &FileQueries<'_>,
    catalog: &CatalogView<'_>,
    site: &Site,
    cancel: &CancellationToken,
) -> Option<Evidence> {
    let owner @ BodyOwner::Function(_) = file.body_owner()? else {
        return None;
    };
    let facts = file.facts();
    let hir = &facts.lowered.module;
    let table = facts.typed.type_table();
    let suffix = file
        .module
        .source()
        .text()
        .get(site.suffix.start..site.suffix.end)?;
    let (root, return_only) = receiver(facts, owner, site, suffix, cancel)?;

    let mut evidence = Evidence {
        values: Vec::new(),
        references: Vec::new(),
        calls: Vec::new(),
        types: Vec::new(),
        construction: Vec::new(),
        type_sources: Vec::new(),
        return_only,
    };
    let within = |span: Span| site.operand.start <= span.start && span.end <= site.operand.end;
    let mut targets = TypeTargets::new(cancel);
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        cancel.check().ok()?;
        let span = hir.expr_span(id);
        let ty = table.expr_type(id)?;
        if !within(span)
            || ty.is_unresolved()
            || ty.is_never()
            || table.method_template(id).is_some()
            || table.callable_coercion(id).is_some()
            || table.interface_coercion(id).is_some()
        {
            return None;
        }
        targets.record(&ty)?;
        evidence.values.push((span, ty));
        let call = table.call_resolution(id);
        match hir.expr(id).kind {
            ExprKind::Literal(_) => {}
            ExprKind::Name { .. } => {
                let target = match facts.names.expr_resolution(id)? {
                    name @ (ResolvedName::Param(_) | ResolvedName::Local(_)) => {
                        Target::Binding(facts.declarations.target(name)?.origin)
                    }
                    ResolvedName::Definition(id) | ResolvedName::UnitConstructor(id) => {
                        definition(view, id)
                    }
                    name => definition(view, facts.declarations.definition(name)?.clone()),
                };
                evidence.references.push((span, target));
            }
            ExprKind::Field { receiver, .. } => {
                let target = definition(view, table.expr_field(id)?.clone());
                evidence.references.push((span, target));
                pending.push(receiver);
            }
            ExprKind::Call { callee, args, .. } => {
                let selected = call.as_ref()?;
                // Named callees and method selectors are not value expressions:
                // their identity comes from the checked call, not a guessed type.
                if matches!(selected.target, CallTarget::Value) {
                    pending.push(callee);
                } else if let Some(receiver) = selected.receiver {
                    pending.push(receiver);
                }
                pending.extend(args.iter());
            }
            ExprKind::Prefix { expr, .. }
            | ExprKind::Await { expr }
            | ExprKind::Cast { expr, .. } => pending.push(expr),
            ExprKind::Binary { lhs, rhs, .. } => pending.extend([lhs, rhs]),
            ExprKind::Range { start, end, .. } => {
                pending.extend(start);
                pending.extend(end);
            }
            ExprKind::Index { receiver, index } => pending.extend([receiver, index]),
            ExprKind::Collection { operands, .. } => {
                let resolved = table.collection(id)?;
                // The checked table records applied protocols, not their physical providers.
                for contract in iter::once(&resolved.constructor).chain(&resolved.insertion) {
                    targets.record(contract)?;
                    let (implementation, arguments) = catalog
                        .concrete_interface_implementation(
                            contract,
                            &resolved.receiver,
                            &Default::default(),
                            ImplementationSearchLimits::PROOF,
                            cancel,
                        )
                        .ok()??;
                    let origin = view
                        .module_by_identity(implementation.module())?
                        .implementation_location(&implementation)?;
                    evidence.construction.push(CollectionDispatch {
                        site: span,
                        implementation,
                        origin,
                        arguments,
                    });
                }
                pending.extend(operands.iter());
            }
            ExprKind::Array { elements, .. } | ExprKind::Tuple(elements) => {
                pending.extend(elements.iter())
            }
            _ => return None,
        }
        if let Some(call) = call {
            evidence.record_call(view, facts, id, call, &mut targets)?;
        }
    }
    for (id, span) in hir.nodes.body_type_ref_sites(owner) {
        cancel.check().ok()?;
        if within(span) {
            let reference = table.type_ref(id)?;
            if reference.ty.is_unresolved() {
                return None;
            }
            targets.reference(reference)?;
            evidence.types.push((span, reference.clone()));
        }
    }
    evidence.type_sources = targets.origins(view, identity)?;
    Some(evidence)
}

// A selected call can still return bool after an argument mismatch. Use
// diagnostics retained before presentation limits, not the published list.
fn receiver(
    facts: FileFacts<'_>,
    owner: BodyOwner,
    site: &Site,
    suffix: &str,
    cancel: &CancellationToken,
) -> Option<(ExprId, bool)> {
    let hir = &facts.lowered.module;
    let mut field = None;
    let mut missing = None;
    let mut missing_arm = None;
    let mut pattern = None;
    let mut bare_return = None;
    if let Recovery::Binding(binding) = site.recovery {
        for (id, stmt) in hir.nodes.body_statements(owner) {
            cancel.check().ok()?;
            if hir.stmt_span(id) == binding
                && let StmtKind::Binding {
                    pattern: leaf,
                    initializer,
                    ..
                } = stmt.kind
                && matches!(hir.expr(initializer).kind, ExprKind::Missing)
            {
                missing = Some(initializer);
                pattern = Some(leaf);
                break;
            }
        }
        pattern?;
    }
    for (id, span) in hir.nodes.body_expression_sites(owner) {
        cancel.check().ok()?;
        if span == site.field
            && let ExprKind::Field { receiver, .. } = hir.expr(id).kind
        {
            field = Some((id, receiver));
        } else if site.recovery == Recovery::Return
            && span == site.suffix
            && matches!(hir.expr(id).kind, ExprKind::Return(None))
        {
            bare_return = Some(id);
        } else if span == site.suffix {
            let child = match (site.recovery, hir.expr(id).kind) {
                (
                    Recovery::If,
                    ExprKind::If {
                        condition: Condition::Expr(condition),
                        ..
                    },
                ) => condition,
                (Recovery::For, ExprKind::For { iterable, .. }) => iterable,
                (Recovery::Match, ExprKind::Match { scrutinee, arms }) => {
                    let (arm, rest) = arms.split_first()?;
                    if !rest.is_empty()
                        || arm.guard.is_some()
                        || !matches!(hir.pattern(arm.pattern).kind, PatternKind::Missing)
                        || !matches!(hir.expr(arm.expr).kind, ExprKind::Missing)
                    {
                        return None;
                    }
                    missing_arm = Some(arm.expr);
                    scrutinee
                }
                _ => continue,
            };
            if matches!(hir.expr(child).kind, ExprKind::Missing) {
                missing = Some(child);
            }
        }
    }
    if site.recovery == Recovery::Match {
        missing?;
        missing_arm?;
    }
    let (field, receiver) = field?;
    let body = facts.typed.body(owner)?;
    let mut return_only = false;
    if body.is_valid() {
        return Some((receiver, return_only));
    }
    // Synthetic missing expressions can share an empty span. Consume only
    // errors at the recovered sibling's exact slots in this lowering.
    let mut recovered = false;
    let mut selector = Some(field);
    for error in body
        .diagnostics()
        .iter()
        .filter(|d| d.severity == Severity::Error)
    {
        cancel.check().ok()?;
        let BodyAnchor::Node { kind, slot } = error.anchor else {
            return None;
        };
        let expected = match (&error.kind, kind) {
            (DiagnosticKind::ExpectedExpression, BodySourceKind::Expr) => {
                // Both missing nodes in `match;` have span 0..0. Diagnostics
                // for both are anchored at the first one (the scrutinee).
                let first = missing?;
                if missing_arm.take().is_none() {
                    missing = None;
                }
                first.index()
            }
            (DiagnosticKind::PatternTypeMismatch { .. }, BodySourceKind::Pattern) => {
                pattern.take()?.index()
            }
            (DiagnosticKind::UnknownName { name }, BodySourceKind::Expr)
                if name == suffix && site.recovery == Recovery::Field =>
            {
                selector.take()?.index()
            }
            (DiagnosticKind::ReturnTypeMismatch { .. }, BodySourceKind::Expr)
                if site.direct.is_some() =>
            {
                bare_return.take()?.index()
            }
            // A partial `.ret;` discards the final value, leaving a unit
            // block. Only returning the value can repair this diagnostic.
            (DiagnosticKind::ReturnTypeMismatch { .. }, BodySourceKind::Block)
                if matches!(site.boundary, Some(Boundary::Statement { .. }))
                    && site.recovery == Recovery::Field
                    && !return_only =>
            {
                return_only = true;
                site.direct?.0.index()
            }
            _ => return None,
        };
        if slot as usize != expected {
            return None;
        }
        recovered = true;
    }
    recovered.then_some((receiver, return_only))
}

impl Evidence {
    pub(super) fn ty(&self) -> &Ty {
        &self.values[0].1
    }

    fn record_call(
        &mut self,
        view: &ProjectView,
        facts: FileFacts<'_>,
        id: ExprId,
        call: ResolvedCall,
        targets: &mut TypeTargets<'_>,
    ) -> Option<()> {
        let hir = &facts.lowered.module;
        let span = hir.expr_span(id);
        let signature = call.signature?;
        if signature.return_type.is_unresolved()
            || signature
                .params
                .iter()
                .chain(&call.type_arguments)
                .any(Ty::is_unresolved)
        {
            return None;
        }
        targets.record(&signature.return_type)?;
        for ty in signature.params.iter().chain(&call.type_arguments) {
            targets.record(ty)?;
        }
        let target = match call.target {
            CallTarget::Function(function) => CallTarget::Function(
                facts
                    .declarations
                    .definition(ResolvedName::Function(function))?
                    .clone(),
            ),
            CallTarget::SourceFunction(id) => CallTarget::SourceFunction(id),
            CallTarget::TraitMethod { method, interface } => {
                targets.record(&interface)?;
                CallTarget::TraitMethod { method, interface }
            }
            CallTarget::Value => CallTarget::Value,
            CallTarget::TerminatingCallee => return None,
        };
        if let CallTarget::Function(id)
        | CallTarget::SourceFunction(id)
        | CallTarget::TraitMethod { method: id, .. } = &target
        {
            self.references.push((span, definition(view, id.clone())));
        }
        self.calls.push((
            span,
            ResolvedCall {
                target,
                receiver: call.receiver.map(|receiver| hir.expr_span(receiver)),
                type_arguments: call.type_arguments,
                signature: Some(signature),
            },
        ));
        Some(())
    }
}

fn definition(view: &ProjectView, id: DefinitionId) -> Target {
    let origin = view
        .declaration(&DeclarationId::Definition(id.clone()))
        .map(|d| d.origin);
    Target::Definition(id, origin)
}
