//! Generate a header from authored binders, then check its applied receiver and predicates.

use super::{Evidence, Request};
use crate::{
    AnalyzerQueries,
    ide::{
        code_actions::{EditPlan, local::Origin, recheck},
        imports::SourceEdit,
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::hir::{
    ids::HirOwner,
    item::{Item, behavior::Impl},
};
use kagari_sema::{
    db::ModuleView, declarations::DeclarationId, resolver::resolved::ResolvedName,
    typeck::table::ResolvedTypeTarget,
};
use kagari_syntax::ast::{borrow::AstNode, visit::NodeRef};
use kagari_types::ty::{GenericBound, GenericParam, Ty, TyKind, substitution::TypeSubstitution};
use std::slice;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::ide::code_actions) struct Header {
    declaration: (DefinitionId, Origin),
    parameters: Vec<String>,
    bounds: Vec<GenericBound>,
    references: Vec<(DefinitionId, Origin)>,
}

pub(super) fn plan(request: &Request<'_>) -> Option<EditPlan> {
    let Request {
        module,
        selection,
        cancel,
        ..
    } = *request;
    let syntax = module.syntax();
    let node = NodeRef::ModuleBody(syntax.body()).children().find(|node| {
        let span = node.body_span();
        span.start <= selection.start && selection.end <= span.end && cancel.check().is_ok()
    })?;
    let site = node.body_span();
    let (generics, predicates) = match node {
        NodeRef::StructDef(item) => (item.generic_params(), item.where_clause()),
        NodeRef::EnumDef(item) => (item.generic_params(), item.where_clause()),
        _ => return None,
    };
    let name = node.declaration_name()?.body_span();
    let header_end = predicates
        .map(|p| p.body_span().end)
        .or_else(|| generics.map(|g| g.body_span().end))
        .unwrap_or(name.end);
    if (selection != site && selection.end > header_end) || !request.valid() {
        return None;
    }
    let hir = &module.lowered().module;
    let item = module
        .items()
        .items
        .iter()
        .copied()
        .find(|item| hir.item_site(*item).full == site)?;
    let (resolved, count) = match item {
        Item::Struct(id) => (
            ResolvedName::Struct(id),
            module.items().structs[id.index()].generic_params.len(),
        ),
        Item::Enum(id) => (
            ResolvedName::Enum(id),
            module.items().enums[id.index()].generic_params.len(),
        ),
        _ => return None,
    };
    let decl = module
        .signature_declarations(cancel)
        .ok()?
        .target(resolved)?;
    let DeclarationId::Definition(id) = &decl.id else {
        return None;
    };
    if decl.origin != request.source.span(name)? || duplicate(request, id)? {
        return None;
    }
    let mut parameters = Vec::new();
    let mut header = String::from("impl");
    if let Some(list) = generics {
        header.push_str(request.text(list.body_span())?);
        for param in list.params() {
            cancel.check().ok()?;
            parameters.push(param.name_text()?);
        }
    }
    if count != parameters.len() {
        return None;
    }
    header.push(' ');
    header.push_str(request.text(name)?);
    if !parameters.is_empty() {
        header.push('<');
        header.push_str(&parameters.join(", "));
        header.push('>');
    }
    if let Some(clause) = predicates {
        header.push(' ');
        header.push_str(request.text(clause.body_span())?);
    }
    let signatures = module.signatures(cancel).ok()?.signature_facts();
    let mut references = Vec::new();
    for (ty, span) in hir.nodes.type_ref_sites() {
        cancel.check().ok()?;
        if ty.owner() != HirOwner::Declaration {
            break;
        }
        if name.end <= span.start
            && span.end <= header_end
            && let Some(
                ResolvedTypeTarget::Source(target) | ResolvedTypeTarget::AssociatedType(target),
            ) = signatures.type_ref(ty)?.target.as_ref()
        {
            let origin = request
                .view
                .declaration(&DeclarationId::Definition(target.clone()))?
                .origin;
            references.push((target.clone(), Origin(origin)));
        }
    }
    let evidence = Header {
        declaration: (id.clone(), Origin(decl.origin)),
        parameters,
        bounds: bounds(module, site, cancel)?,
        references,
    };
    let (newline, indent) = request.layout(site.start);
    // Keep a same-line trailing comment attached to the type, not the new impl.
    let rest = request.source.text().get(site.end..)?;
    let line = rest.split('\n').next()?.trim_end_matches('\r');
    let at = if line.trim_start().starts_with("//") {
        site.end + line.len()
    } else {
        site.end
    };
    let prefix = format!("{newline}{newline}{indent}");
    let start = at + prefix.len();
    let edit = SourceEdit {
        span: Span::new(at, at),
        text: format!("{prefix}{header} {{{newline}{indent}}}"),
    };
    let inserted = Span::new(start, at + edit.text.len());
    validate(request, &edit, inserted, &evidence)?;
    request.finish(site, edit, Evidence::Generate(evidence))
}

/// Impl parameters have a different owner from the declaration's binders.
/// Compare the predicates after substitution, never by name or raw slot ID.
fn validate(
    request: &Request<'_>,
    edit: &SourceEdit,
    inserted: Span,
    evidence: &Header,
) -> Option<()> {
    let id = &evidence.declaration.0;
    let count = evidence.parameters.len();
    let cancel = request.cancel;
    let file = request.source.id();
    let draft = recheck::edited(request.view, file, slice::from_ref(edit), cancel)?;
    let updated = draft.queries().analysis_at(file, inserted.start)?;
    if updated.identity() != request.module.identity()
        || !updated.syntax().physical_parse().diagnostics().is_empty()
        || !updated.declarations_eligible(cancel).ok()?
    {
        return None;
    }
    let implementation =
        updated.items().impls.iter().find(|item| {
            updated.lowered().module.item_site(Item::Impl(item.id)).full == inserted
        })?;
    if !empty(implementation) {
        return None;
    }
    let target = &updated
        .signatures(cancel)
        .ok()?
        .signature_facts()
        .type_ref(implementation.for_type?)?
        .ty;
    let (TyKind::Struct(applied) | TyKind::ValueStruct(applied) | TyKind::Enum(applied)) =
        target.kind()
    else {
        return None;
    };
    let binder = updated
        .signature_declarations(cancel)
        .ok()?
        .impl_identity(implementation.id)?;
    let args = (0..count)
        .map(|position| {
            Ty::parameter(GenericParam {
                owner: binder.into(),
                position,
            })
        })
        .collect::<Vec<_>>();
    if &applied.declaration != id
        || applied.arguments != args
        || TypeSubstitution::for_owner(id, &args)
            .apply_bounds(&evidence.bounds, cancel)
            .ok()?
            != bounds(updated, inserted, cancel)?
    {
        return None;
    }
    Some(())
}

fn bounds(
    module: ModuleView<'_>,
    site: Span,
    cancel: &CancellationToken,
) -> Option<Vec<GenericBound>> {
    let bounds = module.signatures(cancel).ok()?.declaration_bounds(
        module.lowered(),
        module.signature_declarations(cancel).ok()?,
        site,
    );
    GenericBound::normalize(
        bounds
            .into_iter()
            .map(|(ty, constraints)| GenericBound { ty, constraints }),
        cancel,
    )
    .ok()
}

fn empty(item: &Impl) -> bool {
    item.trait_ref.is_none()
        && item.methods.is_empty()
        && item.associated_consts.is_empty()
        && item.associated_types.is_empty()
}

// Even an empty inherent block in another module, or through a transparent
// alias, has a checked receiver but no entry in the method index.
fn duplicate(request: &Request<'_>, id: &DefinitionId) -> Option<bool> {
    for module in request.view.modules() {
        request.cancel.check().ok()?;
        for item in &module.items().impls {
            request.cancel.check().ok()?;
            if !empty(item) {
                continue;
            }
            let types = module.signatures(request.cancel).ok()?.signature_facts();
            let ty = &types.type_ref(item.for_type?)?.ty;
            if ty
                .nominal_identity()
                .is_some_and(|(target, _)| target == id)
            {
                return Some(true);
            }
        }
    }
    Some(false)
}
