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
    db::ModuleView,
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::{GenericBounds, table::ResolvedTypeTarget},
};
use kagari_syntax::ast::{borrow::AstNode, visit::NodeRef};
use kagari_types::ty::{GenericBound, TyKind, substitution::TypeSubstitution};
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
    let declarations = module.signature_declarations(cancel).ok()?;
    let decl = declarations.target(resolved)?;
    let DeclarationId::Definition(id) = &decl.id else {
        return None;
    };
    if decl.origin != request.source.span(name)? {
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
    let signatures = module.signatures(cancel).ok()?;
    let facts = signatures.signature_facts();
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
            ) = facts.type_ref(ty)?.target.as_ref()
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
        bounds: normalized_bounds(
            signatures.declaration_bounds(module.lowered(), declarations, site),
            cancel,
        )?,
        references,
    };
    if duplicate(request, &evidence)? {
        return None;
    }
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

fn validate(
    request: &Request<'_>,
    edit: &SourceEdit,
    inserted: Span,
    evidence: &Header,
) -> Option<()> {
    let cancel = request.cancel;
    let file = request.source.id();
    let draft = recheck::prepare(request.view, file, cancel)?.edited(slice::from_ref(edit))?;
    let updated = draft.queries().analysis_at(file, inserted.start)?;
    if updated.identity() != request.module.identity()
        || !updated.syntax().physical_parse().diagnostics().is_empty()
        || !updated.declarations_eligible(cancel).ok()?
    {
        return None;
    }
    let item =
        updated.items().impls.iter().find(|item| {
            updated.lowered().module.item_site(Item::Impl(item.id)).full == inserted
        })?;
    matches_header(updated, item, evidence, BinderOrder::Exact, cancel)?.then_some(())
}

enum BinderOrder {
    Exact,
    Any,
}

fn matches_header(
    module: ModuleView<'_>,
    implementation: &Impl,
    evidence: &Header,
    order: BinderOrder,
    cancel: &CancellationToken,
) -> Option<bool> {
    let id = &evidence.declaration.0;
    let count = evidence.parameters.len();
    if !empty(implementation) || implementation.generic_params.len() != count {
        return Some(false);
    }
    let signatures = module.signatures(cancel).ok()?;
    let target = &signatures
        .signature_facts()
        .type_ref(implementation.for_type?)?
        .ty;
    let (TyKind::Struct(applied) | TyKind::ValueStruct(applied) | TyKind::Enum(applied)) =
        target.kind()
    else {
        return Some(false);
    };
    if &applied.declaration != id || applied.arguments.len() != count {
        return Some(false);
    }
    let declarations = module.signature_declarations(cancel).ok()?;
    let binder = declarations.impl_identity(implementation.id)?;
    // Existing impls may permute binders. Require a bijection before
    // substituting so a specialization cannot collapse distinct predicates.
    let mut seen = vec![false; count];
    for (index, argument) in applied.arguments.iter().enumerate() {
        cancel.check().ok()?;
        let TyKind::Parameter(param) = argument.kind() else {
            return Some(false);
        };
        if param.owner.authored() != Some(binder)
            || param.position >= count
            || seen[param.position]
            || (matches!(order, BinderOrder::Exact) && param.position != index)
        {
            return Some(false);
        }
        seen[param.position] = true;
    }
    let site = module
        .lowered()
        .module
        .item_site(Item::Impl(implementation.id))
        .full;
    let expected = TypeSubstitution::for_owner(id, &applied.arguments)
        .apply_bounds(&evidence.bounds, cancel)
        .ok()?;
    let actual = signatures.declaration_bounds(module.lowered(), declarations, site);
    Some(expected == normalized_bounds(actual, cancel)?)
}

fn normalized_bounds(
    bounds: GenericBounds,
    cancel: &CancellationToken,
) -> Option<Vec<GenericBound>> {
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
fn duplicate(request: &Request<'_>, evidence: &Header) -> Option<bool> {
    for module in request.view.modules() {
        request.cancel.check().ok()?;
        for item in &module.items().impls {
            request.cancel.check().ok()?;
            if matches_header(module, item, evidence, BinderOrder::Any, request.cancel)? {
                return Some(true);
            }
        }
    }
    Some(false)
}
