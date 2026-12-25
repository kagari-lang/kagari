use crate::{ide::visibility::retain_hidden, snapshot::SnapshotQueries};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_hir::{hir::ids::TypeRefId, imports::ResolvedTarget};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::ModuleView,
    declarations::{Declaration, DeclarationId},
    resolver::resolved::ResolvedName,
    typeck::table::ResolvedTypeTarget,
};
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        item::VisibilityKind,
        visit::{ElementRef, NodeRef},
    },
    token::TokenKind,
};
use kagari_types::names::NameNamespace;
use std::{collections::HashSet, slice};

pub(super) struct DeclarationText {
    pub(super) container: Option<String>,
    pub(super) header: String,
    // Replacing the generic header with a checked call label must keep
    // the declaration's access, even through a re-export.
    pub(super) call_visibility: &'static str,
    pub(super) docs: String,
}

pub(super) fn at(
    queries: &SnapshotQueries<'_>,
    declaration: &Declaration,
    requester: ModuleView<'_>,
    cancel: &CancellationToken,
) -> Result<Option<DeclarationText>, AnalysisError> {
    let owner = match &declaration.id {
        DeclarationId::Definition(id) | DeclarationId::GenericParameter { owner: id, .. } => id,
        DeclarationId::Binding(_) => return Ok(None),
    };
    let Some(module) = queries.analysis.module_by_identity(owner.module()) else {
        return Ok(None);
    };
    let Some(range) = module.source().local_range(declaration.origin) else {
        return Ok(None);
    };
    let syntax = module.syntax();
    let mut result = None;
    let mut container = None;
    syntax.visit_owned(&mut |node| {
        let span = node.body_span();
        if cancel.check().is_err()
            || result.is_some()
            || span.start > range.start
            || span.end < range.end
        {
            return false;
        }
        if node
            .declaration_name()
            .is_some_and(|name| name.body_span() == range)
        {
            result = Some(DeclarationText {
                container: container.take(),
                header: header(node),
                call_visibility: call_visibility(node),
                docs: node.documentation(),
            });
            return false;
        }
        if matches!(node, NodeRef::TraitDef(_))
            || (matches!(node, NodeRef::ImplBlock(_)) && module.identity() == requester.identity())
        {
            container = Some(header(node));
        }
        true
    });
    cancel.check()?;
    if let Some(text) = &mut result
        && let DeclarationId::Definition(id) = &declaration.id
    {
        preview(&mut text.header, module, id, requester, cancel)?;
    }
    Ok(result)
}

fn call_visibility(node: NodeRef<'_>) -> &'static str {
    let visibility = match node {
        NodeRef::FnDef(item) => item.visibility(),
        NodeRef::MethodDef(item) => item.visibility(),
        _ => return "",
    };
    match visibility {
        VisibilityKind::Private => "",
        VisibilityKind::Public => "pub ",
        VisibilityKind::PublicCrate => "pub(crate) ",
        VisibilityKind::PublicSuper => "pub(super) ",
    }
}

fn header(node: NodeRef<'_>) -> String {
    let span = node.body_span();
    let end = header_end(node).unwrap_or(span.end);
    node.source().text()[span.start..end].trim_end().to_owned()
}

fn header_end(node: NodeRef<'_>) -> Option<usize> {
    let start = match node {
        NodeRef::FnDef(item) => item.body()?.body_span().start,
        NodeRef::MethodDef(item) => item.body()?.body_span().start,
        NodeRef::StructDef(item) => item.field_list()?.body_span().start,
        NodeRef::NativeTypeDef(item) => item.field_list()?.body_span().start,
        NodeRef::EnumDef(item) => item.variant_list()?.body_span().start,
        NodeRef::TraitDef(_) | NodeRef::ImplBlock(_) => {
            return direct_token(node, TokenKind::LBrace);
        }
        NodeRef::ConstDef(_) | NodeRef::StaticDef(_) => return direct_token(node, TokenKind::Eq),
        _ => return None,
    };
    Some(start)
}

/// Keep the declaration's spelling without expanding an aggregate's full body
/// or copying inaccessible field text. One large payload can fill the preview.
fn preview(
    header: &mut String,
    owner: ModuleView<'_>,
    id: &DefinitionId,
    requester: ModuleView<'_>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    const MAX_MEMBERS: usize = 6;
    const MAX_PREVIEW_BYTES: usize = 480;
    let module = &owner.lowered().module;
    let (fields, variants) = match owner.declarations().definition_target(id) {
        Some(ResolvedName::Struct(slot)) => (
            module.headers.structs[slot.index()].fields.as_slice(),
            &[][..],
        ),
        Some(ResolvedName::NativeType(slot)) => (
            module.headers.native_types[slot.index()].fields.as_slice(),
            &[][..],
        ),
        Some(ResolvedName::Enum(slot)) => (
            &[][..],
            module.headers.enums[slot.index()].variants.as_slice(),
        ),
        _ => return Ok(()),
    };
    let fields = fields.iter().map(|field| {
        field
            .visibility
            .allows(owner.identity(), requester.identity())
            .then(|| (module.field_site(field.id).full, slice::from_ref(&field.ty)))
    });
    let variants = variants.iter().map(|variant| {
        Some((
            module.variant_site(variant.id).full,
            variant.payload.as_slice(),
        ))
    });
    let mut preview = Vec::new();
    let mut left = MAX_PREVIEW_BYTES;
    let mut omitted = false;
    for member in fields.chain(variants) {
        cancel.check()?;
        let Some((span, types)) = member else {
            continue;
        };
        let text = &owner.source().text()[span.start..span.end];
        if preview.len() == MAX_MEMBERS || text.len() > left {
            omitted = true;
            break;
        }
        left -= text.len();
        preview.push((text, types));
    }
    if preview.is_empty() && !omitted {
        return Ok(());
    }
    if requester.identity() != owner.identity() && !preview.is_empty() {
        let before = preview.len();
        retain_visible(&mut preview, owner, requester, cancel)?;
        omitted |= before != preview.len();
    }
    header.push_str(" {");
    for (text, _) in preview {
        header.push_str("\n    ");
        header.push_str(text);
        header.push(',');
    }
    if omitted {
        header.push_str("\n    …");
    }
    header.push_str("\n}");
    Ok(())
}

/// The preview copies written type names. Check those targets, including
/// aliases erased by normalization and qualifiers hidden by a re-export.
fn retain_visible(
    preview: &mut Vec<(&str, &[TypeRefId])>,
    owner: ModuleView<'_>,
    requester: ModuleView<'_>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let signatures = owner.signatures(cancel)?.signature_facts();
    let names = requester.names();
    let mut hidden = HashSet::new();
    let mut targets = Vec::new();
    let mut visible = Vec::new();
    for (_, types) in preview.iter() {
        let start = targets.len();
        let mut pending = types.to_vec();
        let mut valid = true;
        while let Some(id) = pending.pop() {
            cancel.check()?;
            let Some(reference) = signatures.type_ref(id).filter(|r| !r.ty.is_unresolved()) else {
                valid = false;
                break;
            };
            let kind = owner.lowered().module.type_ref(id).kind;
            kind.push_children(&mut pending);
            let Some(ResolvedTypeTarget::Source(target)) = &reference.target else {
                continue;
            };
            if let Some(path) = kind.path().filter(|path| path.len() > 1) {
                let hit = names
                    .catalog
                    .lookup_path(&names.items, path, NameNamespace::Type, cancel)?
                    .hit();
                if !hit.is_some_and(|hit| matches!(hit.target, ResolvedTarget::Source(source) if names.catalog.source_definition(&source) == Some(target))) {
                    valid = false;
                    break;
                }
            } else if target.module() != requester.identity() {
                hidden.insert(target.clone());
                targets.push(target);
            }
        }
        visible.push(valid.then_some(start..targets.len()));
    }
    retain_hidden(requester, &mut hidden, cancel)?;
    let mut checks = visible.into_iter();
    preview.retain(|_| {
        checks
            .next()
            .flatten()
            .is_some_and(|range| targets[range].iter().all(|id| !hidden.contains(*id)))
    });
    Ok(())
}

fn direct_token(node: NodeRef<'_>, kind: TokenKind) -> Option<usize> {
    node.elements()
        .into_iter()
        .find_map(|element| match element {
            ElementRef::Token(token) if token.lexical_kind() == kind => Some(token.span().start),
            _ => None,
        })
}
