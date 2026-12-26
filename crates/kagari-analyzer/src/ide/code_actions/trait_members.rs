//! Insert all available stubs for a missing trait implementation.

use crate::{
    AnalyzerQueries,
    ide::{
        code_actions::{EditPlan, EditTarget},
        imports::SourceEdit,
        trait_stubs,
    },
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView, declarations::DeclarationId};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
};

pub(super) fn missing(
    view: &ProjectView,
    source: &SourceFile,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let Some(module) = view.queries().analysis_at(source.id(), span.start) else {
        return Ok(None);
    };
    let Some(missing) = trait_stubs::missing_members(view, module, span, cancel)? else {
        return Ok(None);
    };
    if missing.stubs.is_empty() {
        return Ok(None);
    }
    let syntax = module.syntax();
    let closing = NodeRef::ModuleBody(syntax.body())
        .children()
        .find_map(|node| {
            let range = node.body_span();
            if !matches!(node, NodeRef::ImplBlock(_))
                || range.start < span.start
                || range.end > span.end
            {
                return None;
            }
            node.elements()
                .into_iter()
                .rev()
                .find_map(|element| match element {
                    ElementRef::Token(token) if token.kind() == SyntaxKind::RBrace => {
                        Some(token.span().start)
                    }
                    _ => None,
                })
        });
    let DeclarationId::Definition(contract) = missing.contract.id else {
        return Ok(None);
    };
    let stubs = missing
        .stubs
        .into_iter()
        .map(|stub| stub.source)
        .collect::<Vec<_>>();
    Ok(closing.map(|offset| EditPlan {
        title: format!("Implement missing {} members", missing.contract.name),
        target: Some(EditTarget::Declaration(contract, missing.contract.origin)),
        edits: vec![insert_members(source.text(), span.start, offset, &stubs)],
    }))
}

fn insert_members(text: &str, impl_start: usize, close: usize, members: &[String]) -> SourceEdit {
    let close_line = text[..close].rfind('\n').map_or(0, |end| end + 1);
    let impl_line = text[..impl_start].rfind('\n').map_or(0, |end| end + 1);
    let prefix = &text[impl_line..impl_start];
    let prefix = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut insertion = String::new();
    let inline = !text[close_line..close].trim().is_empty();
    let start = if inline {
        insertion.push_str(newline);
        close
    } else {
        close_line
    };
    for member in members {
        insertion.push_str(prefix);
        insertion.push_str("    ");
        insertion.push_str(member);
        insertion.push_str(newline);
    }
    if inline {
        insertion.push_str(prefix);
    }
    SourceEdit {
        span: Span::new(start, start),
        text: insertion,
    }
}
