//! Inferred types for visible syntax, using the checked body that owns each site.

mod sites;
#[cfg(test)]
mod tests;

use self::sites::Subjects;
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::item::Item;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{BodyView, ModuleView, ProjectView},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_types::ty::{Ty, TyKind};
use std::collections::BTreeMap;

/// Presentation options independent of the request transport.
#[derive(Debug, Clone, Copy)]
pub struct HintKinds {
    pub binding_types: bool,
    pub closure_parameter_types: bool,
    pub chained_types: bool,
}

/// A checked inferred type with a physical byte insertion point and optional definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub offset: usize,
    pub label: String,
    pub location: Option<FileSpan>,
}

/// Computes inlay hints in a half-open physical viewport. Only syntax overlapping
/// the viewport can contribute, and only its owning bodies are prepared for types.
pub fn hints(
    view: &ProjectView,
    input: &SourceFile,
    viewport: Span,
    kinds: HintKinds,
    cancel: &CancellationToken,
) -> Result<Vec<Hint>, AnalysisError> {
    cancel.check()?;
    if viewport.start >= viewport.end
        || input.text().get(viewport.start..viewport.end).is_none()
        || !(kinds.binding_types || kinds.closure_parameter_types || kinds.chained_types)
        || !view
            .physical_sources()
            .file(input.id())
            .is_some_and(|source| source.revision() == input.revision())
    {
        return Ok(Vec::new());
    }
    let mut output = BTreeMap::new();
    for module in view.modules() {
        cancel.check()?;
        let source = module.source();
        if source.origin_id() != input.id()
            || source
                .inline_range()
                .is_some_and(|range| !sites::overlap(range, viewport))
        {
            continue;
        }
        let mut subjects = sites::gather(module, viewport, kinds, cancel)?;
        if subjects.is_empty() {
            continue;
        }
        for (item, name) in body_declarations(module) {
            cancel.check()?;
            let Some(site) = module.lowered().module.item_site(item).name else {
                continue;
            };
            let Some(subjects) = subjects.remove(&site.start) else {
                continue;
            };
            let Some(definition) = module.signature_declarations(cancel)?.definition(name) else {
                continue;
            };
            let Some(body) = module.body(definition, cancel)? else {
                continue;
            };
            collect(view, &body, viewport, &subjects, &mut output, cancel)?;
        }
    }
    Ok(output.into_values().collect())
}

fn body_declarations(module: ModuleView<'_>) -> impl Iterator<Item = (Item, ResolvedName)> {
    module
        .items()
        .functions
        .iter()
        .map(|item| (Item::Function(item.id), ResolvedName::Function(item.id)))
        .chain(
            module
                .items()
                .consts
                .iter()
                .map(|item| (Item::Const(item.id), ResolvedName::Const(item.id))),
        )
        .chain(
            module
                .items()
                .statics
                .iter()
                .map(|item| (Item::Static(item.id), ResolvedName::Static(item.id))),
        )
}

fn collect(
    view: &ProjectView,
    body: &BodyView<'_>,
    viewport: Span,
    subjects: &Subjects,
    output: &mut BTreeMap<usize, Hint>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let nodes = &body.lowered().module.nodes;
    if !subjects.bindings.is_empty() || !subjects.closure_parameters.is_empty() {
        for binding in body.names().bindings() {
            cancel.check()?;
            let ResolvedName::Local(local) = binding.resolved else {
                continue;
            };
            if binding.owner != body.body_owner() {
                continue;
            }
            let Some((_, span)) = nodes.try_local(local) else {
                continue;
            };
            if !sites::contains_point(viewport, span.end) {
                continue;
            }
            if (subjects
                .closure_parameters
                .contains(&(span.start, span.end))
                || subjects
                    .bindings
                    .iter()
                    .any(|pattern| pattern.start <= span.start && span.end <= pattern.end))
                && let Some(ty) = body.type_table().local_type(local)
                && let Some(hint) = label(view, body, span.end, &ty)
            {
                output.insert(hint.offset, hint);
            }
        }
    }
    if !subjects.receivers.is_empty() {
        for (expr, span) in nodes.body_expression_sites(body.body_owner()) {
            cancel.check()?;
            if subjects.receivers.contains(&(span.start, span.end))
                && let Some(ty) = body.expr_type(expr)
                && let Some(hint) = label(view, body, span.end, ty)
            {
                output.insert(hint.offset, hint);
            }
        }
    }
    Ok(())
}

fn label(view: &ProjectView, body: &BodyView<'_>, offset: usize, ty: &Ty) -> Option<Hint> {
    if ty.is_unresolved() {
        return None;
    }
    let id = match ty.kind() {
        TyKind::Host(ty)
        | TyKind::Struct(ty)
        | TyKind::ValueStruct(ty)
        | TyKind::NativeObject(ty)
        | TyKind::Enum(ty)
        | TyKind::Trait(ty) => Some(DeclarationId::Definition(ty.declaration.clone())),
        TyKind::SelfType(id) | TyKind::Projection { member: id, .. } => {
            Some(DeclarationId::Definition(id.clone()))
        }
        TyKind::Parameter(parameter) => {
            parameter
                .owner
                .authored()
                .map(|owner| DeclarationId::GenericParameter {
                    owner: owner.clone(),
                    position: parameter.position,
                })
        }
        _ => None,
    };
    let location = id
        .as_ref()
        .and_then(|id| body.declarations().get(id).or_else(|| view.declaration(id)))
        .map(|declaration| declaration.origin);
    Some(Hint {
        offset,
        label: body.declarations().display_type(ty),
        location,
    })
}
