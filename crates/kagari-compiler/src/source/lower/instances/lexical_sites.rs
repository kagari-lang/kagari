//! Body-relative source coordinates for generated executable identities.

use crate::source::lower::{
    MirLoweringError,
    instances::{Instance, InstanceBody, InstancePlanner},
};
use kagari_common::{cancellation::CancellationToken, span::Span};
use kagari_hir::compile_input::body::{BodyKey, BodyRoot};
use kagari_syntax::{lexer::lex_with_cancellation, token::TokenKind};
use std::collections::{HashMap, hash_map::Entry};

/// One token index per lexical body, shared by its specializations. The concrete
/// enclosing executable (including a resume role) is a separate identity input.
#[derive(Default)]
pub(super) struct LexicalSites {
    bodies: HashMap<BodyKey, BodyTokens>,
}

struct BodyTokens {
    span: Span,
    starts: Vec<usize>,
}

impl BodyTokens {
    fn new(text: &str, span: Span, cancel: &CancellationToken) -> Result<Self, MirLoweringError> {
        let text = text
            .get(span.start..span.end)
            .ok_or(MirLoweringError::MissingBinding("lexical body source"))?;
        let tokens =
            lex_with_cancellation(text, cancel).map_err(|_| MirLoweringError::Cancelled)?;
        let mut starts = Vec::new();
        for token in tokens {
            cancel.check().map_err(|_| MirLoweringError::Cancelled)?;
            if token.kind != TokenKind::Eof && !token.kind.is_trivia() {
                starts.push(span.start + token.span.start);
            }
        }
        Ok(Self { span, starts })
    }

    fn position(&self, site: Span) -> Result<u32, MirLoweringError> {
        if site.start < self.span.start || site.end > self.span.end || site.start >= site.end {
            return Err(MirLoweringError::MissingBinding(
                "generated body lexical site",
            ));
        }
        let position = self
            .starts
            .binary_search(&site.start)
            .map_err(|_| MirLoweringError::MissingBinding("generated body lexical token"))?;
        u32::try_from(position)
            .map_err(|_| MirLoweringError::MissingBinding("generated body lexical token index"))
    }
}

impl InstancePlanner<'_> {
    pub(super) fn lexical_position(
        &mut self,
        parent: &Instance,
        site: Span,
    ) -> Result<u32, MirLoweringError> {
        self.check()?;
        let source = self.origin(parent)?;
        let body = parent
            .body
            .owner()
            .and_then(|owner| source.body_for(owner))
            .ok_or(MirLoweringError::MissingBinding("admitted lexical body"))?;
        let nested = parent.closure.and_then(|id| body.closure(id));
        let key = match parent.closure {
            Some(_) => nested
                .ok_or(MirLoweringError::MissingBinding("admitted lexical closure"))?
                .key(),
            None => body.key(),
        };
        let tokens = match self.lexical_sites.bodies.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let span = if let Some(id) = parent.closure {
                    body.expression_span(id)
                } else {
                    match (parent.body, body.root()) {
                        // Keep authored initializer grouping, even when HIR erased it.
                        (InstanceBody::Static(id), _) => source.static_initializer_span(id),
                        (InstanceBody::Function(_), BodyRoot::Block(id)) => body.block_span(id),
                        _ => None,
                    }
                }
                .ok_or(MirLoweringError::MissingBinding("lexical body span"))?;
                entry.insert(BodyTokens::new(
                    source.source().text(),
                    span,
                    &self.options.cancel,
                )?)
            }
        };
        tokens.position(site)
    }
}
