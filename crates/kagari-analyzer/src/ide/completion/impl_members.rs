//! Complete one missing member of the selected trait implementation.

use super::{CompletionCandidate, CompletionKind, candidate};
use crate::ide::trait_stubs;
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
};
use kagari_syntax::{
    ast::{borrow::Ast, item::ImplBlock, visit::NodeRef},
    token::TokenKind,
};

pub(super) fn candidates(
    view: &ProjectView,
    module: ModuleView<'_>,
    implementation: Ast<'_, ImplBlock>,
    replacement: Span,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let Some(missing) =
        trait_stubs::missing_members(view, module, implementation.body_span(), cancel)?
    else {
        return Ok(Vec::new());
    };
    let mut previous = None;
    for token in NodeRef::ImplBlock(implementation)
        .tokens()
        .take_while(|token| token.span().end <= replacement.start)
    {
        cancel.check()?;
        if !token.lexical_kind().is_trivia() {
            previous = Some(token.lexical_kind());
        }
    }
    let keyword = match previous {
        Some(TokenKind::FnKw) => Some("fn "),
        Some(TokenKind::TypeKw) => Some("type "),
        Some(TokenKind::ConstKw) => Some("const "),
        _ => None,
    };
    let mut candidates = Vec::new();
    for stub in missing.stubs {
        cancel.check()?;
        let insertion = if let Some(keyword) = keyword {
            let Some(rest) = stub.source.strip_prefix(keyword) else {
                continue;
            };
            rest.to_owned()
        } else {
            stub.source
        };
        let mut candidate = candidate(&stub.declaration, CompletionKind::Stub);
        candidate.insertion = Some(insertion);
        candidates.push(candidate);
    }
    Ok(candidates)
}
