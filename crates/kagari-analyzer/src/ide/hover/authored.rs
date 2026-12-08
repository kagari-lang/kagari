use crate::snapshot::SnapshotQueries;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_sema::declarations::{Declaration, DeclarationId};
use kagari_syntax::{
    ast::{
        borrow::AstNode,
        visit::{ElementRef, NodeRef},
    },
    token::TokenKind,
};

pub(super) struct DeclarationText {
    pub(super) header: String,
    pub(super) docs: String,
}

pub(super) fn at(
    queries: &SnapshotQueries<'_>,
    declaration: &Declaration,
    cancel: &CancellationToken,
) -> Result<Option<DeclarationText>, Cancelled> {
    let owner = match &declaration.id {
        DeclarationId::Definition(id) | DeclarationId::GenericParameter { owner: id, .. } => id,
        DeclarationId::Binding(_) => return Ok(None),
    };
    let Some(module) = queries
        .analysis
        .module_graph()
        .node(owner.module())
        .and_then(|node| queries.analysis.module(node.file))
    else {
        return Ok(None);
    };
    let Some(range) = module.source().local_range(declaration.origin) else {
        return Ok(None);
    };
    let syntax = module.syntax();
    let mut result = None;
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
            let end = header_end(node).unwrap_or(span.end);
            let text = &syntax.source().text()[span.start..end];
            result = Some(DeclarationText {
                header: text.trim_end().to_owned(),
                docs: node.documentation(),
            });
            return false;
        }
        true
    });
    cancel.check()?;
    Ok(result)
}

fn header_end(node: NodeRef<'_>) -> Option<usize> {
    let start = match node {
        NodeRef::FnDef(item) => item.body()?.body_span().start,
        NodeRef::MethodDef(item) => item.body()?.body_span().start,
        NodeRef::StructDef(item) => item.field_list()?.body_span().start,
        NodeRef::EnumDef(item) => item.variant_list()?.body_span().start,
        NodeRef::TraitDef(_) => return direct_token(node, TokenKind::LBrace),
        NodeRef::ConstDef(_) | NodeRef::StaticDef(_) => return direct_token(node, TokenKind::Eq),
        _ => return None,
    };
    Some(start)
}

fn direct_token(node: NodeRef<'_>, kind: TokenKind) -> Option<usize> {
    node.elements()
        .into_iter()
        .find_map(|element| match element {
            ElementRef::Token(token) if token.lexical_kind() == kind => Some(token.span().start),
            _ => None,
        })
}
