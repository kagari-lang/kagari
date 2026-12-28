//! Project declared binders from the checked application, never its substitution.

use super::{Evidence, Parameter, SignatureInfo, syntax::ActiveGeneric};
use crate::{file::FileQueries, snapshot::SnapshotQueries};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::hir::{expr::ExprKind, ids::HirOwner};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::ModuleView,
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::table::{CallTarget, ResolvedTypeTarget, TypeReferenceFacts},
};
use kagari_types::names::NameNamespace;

pub(super) fn at(
    queries: &SnapshotQueries<'_>,
    module: ModuleView<'_>,
    body: Option<&FileQueries<'_>>,
    application: ActiveGeneric,
    cancel: &CancellationToken,
) -> Result<Option<SignatureInfo>, AnalysisError> {
    let target = match application.namespace {
        NameNamespace::Type => type_target(module, body, application.span, cancel)?,
        NameNamespace::Value => {
            let Some(body) = body else { return Ok(None) };
            value_target(body, application.span, cancel)?
        }
    };
    let Some(id) = target else { return Ok(None) };
    let Some(owner) = queries.analysis.module_by_identity(id.module()) else {
        return Ok(None);
    };
    let declarations = owner.declarations();
    let Some(site) = declarations.get(&DeclarationId::Definition(id.clone())) else {
        return Ok(None);
    };
    let mut label = site.name.clone();
    label.push('<');
    let mut parameters = Vec::new();
    for name in declarations.parameter_names(&id) {
        cancel.check()?;
        if !parameters.is_empty() {
            label.push_str(", ");
        }
        let start = label.len();
        label.push_str(name);
        parameters.push(Parameter {
            label: Span::new(start, label.len()),
        });
    }
    if application.parameter >= parameters.len() {
        return Ok(None);
    }
    label.push('>');
    SignatureInfo::new(
        queries,
        Some(site),
        label,
        parameters,
        application.parameter,
        Evidence::Generic(application.namespace),
        cancel,
    )
    .map(Some)
}

fn type_target(
    module: ModuleView<'_>,
    body: Option<&FileQueries<'_>>,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<DefinitionId>, AnalysisError> {
    let nodes = &module.lowered().module.nodes;
    let facts: &dyn TypeReferenceFacts = match body {
        Some(body) => body.facts().typed.type_table(),
        None => module.signatures(cancel)?.signature_facts(),
    };
    let local = body
        .and_then(FileQueries::body_owner)
        .into_iter()
        .flat_map(|owner| nodes.body_type_ref_sites(owner));
    let header = nodes
        .type_ref_sites()
        .take_while(|(id, _)| body.is_none() && id.owner() == HirOwner::Declaration);
    for (id, range) in local.chain(header) {
        cancel.check()?;
        // A discarded binding RHS has no matching reference, even if a
        // containing type or another application has the same spelling.
        if range == span
            && let Some(ResolvedTypeTarget::Source(target)) =
                facts.type_ref(id).and_then(|ty| ty.target.as_ref())
        {
            return Ok(Some(target.clone()));
        }
    }
    Ok(None)
}

fn value_target(
    body: &FileQueries<'_>,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<DefinitionId>, Cancelled> {
    let Some(owner) = body.body_owner() else {
        return Ok(None);
    };
    let facts = body.facts();
    let module = &facts.lowered.module;
    for (id, range) in module.nodes.body_expression_sites(owner) {
        cancel.check()?;
        if range != span {
            continue;
        }
        let callee = match module.expr(id).kind {
            ExprKind::Name { .. } => id,
            ExprKind::Call { callee, .. } => callee,
            _ => continue,
        };
        // A callable unit's application belongs to its constructor, not Fn.
        // Lexical resolution also survives incomplete calls and bare paths.
        match facts.names.expr_resolution(callee) {
            Some(ResolvedName::UnitConstructor(target)) => return Ok(Some(target)),
            Some(name @ ResolvedName::Function(_)) => {
                return Ok(facts.declarations.definition(name).cloned());
            }
            Some(ResolvedName::Definition(target))
                if target.kind() == Some(DefinitionKind::Function) =>
            {
                return Ok(Some(target));
            }
            _ => {}
        }
        let table = facts.typed.type_table();
        if let Some((method, _)) = table.method_template(id) {
            return Ok(Some(method.clone()));
        }
        return Ok(table
            .call_resolution(id)
            .and_then(|call| match &call.target {
                CallTarget::SourceFunction(target) => Some(target.clone()),
                CallTarget::Function(function) => facts
                    .declarations
                    .definition(ResolvedName::Function(*function))
                    .cloned(),
                CallTarget::TraitMethod { method, .. } if call.receiver != Some(callee) => {
                    Some(method.clone())
                }
                _ => None,
            }));
    }
    Ok(None)
}
