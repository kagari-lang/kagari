//! Type and argument labels for visible syntax, using the checked body at each site.

mod sites;
#[cfg(test)]
mod tests;

use self::sites::{Argument, Subjects};
use crate::{
    file::{FileQueries, SelectedBody},
    ide::{
        annotations,
        imports::SourceEdit,
        signature::semantic,
        visibility::{hidden_types, redacted},
    },
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{BodyOwner, ExprId},
    item::Item,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_types::ty::{DisplayTarget, Ty};
use std::collections::BTreeMap;

/// Presentation options independent of the request transport.
#[derive(Debug, Clone, Copy)]
pub struct HintKinds {
    pub annotation_edits: bool,
    pub parameter_names: bool,
    pub binding_types: bool,
    pub closure_parameter_types: bool,
    pub chained_types: bool,
}

/// A prefix parameter name or an inferred type, with its original
/// identity for agreement between projects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HintKind {
    Type(Ty),
    Parameter,
}

/// A named component of the unprefixed label and its checked source target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeLink {
    pub range: Span,
    pub location: FileSpan,
}

/// A checked name or inferred type at a physical byte position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub offset: usize,
    pub kind: HintKind,
    pub label: String,
    pub links: Vec<TypeLink>,
    pub annotation: Option<SourceEdit>,
}

enum Subject {
    Parameter(String),
    Type(Ty, Option<SourceEdit>),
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
        || !(kinds.parameter_names
            || kinds.binding_types
            || kinds.closure_parameter_types
            || kinds.chained_types)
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
        let mut pending = BTreeMap::new();
        for (item, owner) in body_declarations(module) {
            cancel.check()?;
            let Some(site) = module.lowered().module.item_site(item).name else {
                continue;
            };
            let Some(subjects) = subjects.remove(&site.start) else {
                continue;
            };
            if let Some(body) = SelectedBody::for_owner(module, owner, site.start, cancel)? {
                collect(
                    view,
                    &body.queries(cancel),
                    viewport,
                    &subjects,
                    kinds.annotation_edits,
                    &mut pending,
                    cancel,
                )?;
            }
        }
        let types = pending.values().filter_map(|subject| match subject {
            Subject::Type(ty, _) => Some(ty),
            _ => None,
        });
        let hidden = hidden_types(module, types, cancel)?;
        for (offset, subject) in pending {
            cancel.check()?;
            let hint = match subject {
                Subject::Parameter(label) => Hint {
                    offset,
                    kind: HintKind::Parameter,
                    label,
                    links: vec![],
                    annotation: None,
                },
                Subject::Type(ty, annotation) => {
                    let display = redacted(&ty, &hidden);
                    let mut links = Vec::new();
                    let label = display.display_with_names(
                        &|p| module.declarations().binder_name(p),
                        |range, target| {
                            if let Some(location) = location(view, module, target, cancel) {
                                links.push(TypeLink { range, location });
                            }
                        },
                    );
                    let annotation = annotation.filter(|_| display == ty);
                    Hint {
                        offset,
                        kind: HintKind::Type(ty),
                        label,
                        links,
                        annotation,
                    }
                }
            };
            output.insert(offset, hint);
        }
    }
    cancel.check()?;
    Ok(output.into_values().collect())
}

fn body_declarations(module: ModuleView<'_>) -> impl Iterator<Item = (Item, BodyOwner)> {
    module
        .items()
        .functions
        .iter()
        .map(|item| (Item::Function(item.id), BodyOwner::Function(item.id)))
        .chain(
            module
                .items()
                .consts
                .iter()
                .map(|item| (Item::Const(item.id), BodyOwner::Const(item.id))),
        )
        .chain(
            module
                .items()
                .statics
                .iter()
                .map(|item| (Item::Static(item.id), BodyOwner::Static(item.id))),
        )
}

fn collect(
    view: &ProjectView,
    file: &FileQueries<'_>,
    viewport: Span,
    subjects: &Subjects,
    annotation_edits: bool,
    output: &mut BTreeMap<usize, Subject>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let facts = file.facts();
    let module = &facts.lowered.module;
    let owner = file.body_owner().expect("selected body");
    let types = facts.typed.type_table();
    let mut edits = if annotation_edits && !subjects.bindings.is_empty() {
        annotations::for_body(view, file, &subjects.bindings, cancel)?
    } else {
        BTreeMap::new()
    };
    if !subjects.bindings.is_empty() || !subjects.closure_parameters.is_empty() {
        for (local, span) in module.nodes.body_local_sites(owner) {
            cancel.check()?;
            if sites::contains_point(viewport, span.end)
                && subjects.includes_local(span)
                && facts.names.binding(&ResolvedName::Local(local)).is_some()
                && let Some(ty) = types.local_type(local)
                && !ty.is_unresolved()
            {
                output.insert(span.end, Subject::Type(ty, edits.remove(&span.end)));
            }
        }
    }
    if subjects.receivers.is_empty() && subjects.calls.is_empty() {
        return Ok(());
    }
    for (expr, span) in module.nodes.body_expression_sites(owner) {
        cancel.check()?;
        let site = (span.start, span.end);
        if subjects.receivers.contains(&site)
            && let Some(ty) = types.expr_type(expr)
            && !ty.is_unresolved()
        {
            output.insert(span.end, Subject::Type(ty, None));
        }
        if let Some(visible) = subjects.calls.get(&site) {
            arguments(file, expr, visible, output, cancel)?;
        }
    }
    Ok(())
}

fn arguments(
    file: &FileQueries<'_>,
    expr: ExprId,
    visible: &[Argument],
    output: &mut BTreeMap<usize, Subject>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let module = &file.facts().lowered.module;
    let ExprKind::Call { callee, args, .. } = module.expr(expr).kind else {
        return Ok(());
    };
    semantic::with_contract(file, expr, callee, cancel, |contract| {
        if contract.parameters.len() != args.len() {
            return Ok(());
        }
        for &Argument { index, offset } in visible {
            cancel.check()?;
            let Some(arg) = args.get(index) else { continue };
            let name = contract.parameters[index].0;
            if name.is_empty() || name == "self" || name.starts_with('_') {
                continue;
            }
            let kind = module.expr(arg).kind;
            if matches!(
                kind,
                ExprKind::Missing | ExprKind::Closure { .. } | ExprKind::Block(_)
            ) {
                continue;
            }
            let written = |expr| match module.expr(expr).kind {
                ExprKind::Name { path } => path.names(&module.nodes).terminal(),
                ExprKind::Field { name, .. } => Some(name),
                _ => None,
            };
            if written(arg) == Some(name)
                || (args.len() == 1
                    && written(callee).is_some_and(|callee| {
                        callee == name
                            || callee
                                .strip_suffix(name)
                                .is_some_and(|prefix| prefix.ends_with('_'))
                    }))
            {
                continue;
            }
            output.insert(offset, Subject::Parameter(name.to_owned()));
        }
        Ok::<_, AnalysisError>(())
    })?
    .transpose()?;
    Ok(())
}

fn location(
    view: &ProjectView,
    module: ModuleView<'_>,
    target: DisplayTarget<'_>,
    cancel: &CancellationToken,
) -> Option<FileSpan> {
    let id = match target {
        DisplayTarget::Definition(id) => DeclarationId::Definition(id.clone()),
        DisplayTarget::Native(family) => {
            let id = family.declaration();
            module
                .names()
                .catalog
                .language_native_source(&id, cancel)
                .ok()??;
            DeclarationId::Definition(id)
        }
        DisplayTarget::Parameter(p) => DeclarationId::GenericParameter {
            owner: p.owner.authored()?.clone(),
            position: p.position,
        },
    };
    view.declaration(&id)?.source_location()
}
