//! Exact-parse geometry used to keep executable recovery out of signature invalidation.

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind, Severity};
use kagari_syntax::{
    ast::{borrow::Ast, expr::BlockExpr, item::MethodDef, views::ItemView, visit::NodeRef},
    parser::Parse,
    token::TokenKind,
};
use std::sync::OnceLock;

/// Exact physical syntax and lazily inspected recovery boundaries.
#[derive(Debug)]
pub(super) struct PhysicalParse {
    pub(super) parse: Parse,
    errors: OnceLock<ErrorBoundaries>,
}

impl PhysicalParse {
    pub(super) fn new(parse: Parse) -> Self {
        Self {
            parse,
            errors: OnceLock::new(),
        }
    }

    pub(super) fn has_header_errors(
        &self,
        declarations: &[Diagnostic],
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        if self.parse.diagnostics().is_empty() && declarations.is_empty() {
            return Ok(false);
        }
        if self.errors.get().is_none() {
            let boundaries = ErrorBoundaries::prepare(&self.parse, cancel)?;
            cancel.check()?;
            let _ = self.errors.set(boundaries);
        }
        let boundaries = self.errors.get().expect("prepared error boundaries");
        if boundaries.has_parser_header_errors {
            return Ok(true);
        }
        for diagnostic in declarations {
            cancel.check()?;
            if boundaries.affects_header(diagnostic, false) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[derive(Debug)]
struct ErrorBoundaries {
    bodies: Vec<ExecutableBody>,
    has_parser_header_errors: bool,
}

impl ErrorBoundaries {
    fn prepare(parse: &Parse, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut bodies = Vec::new();
        let mut modules = vec![parse.module()];
        while let Some(module) = modules.pop() {
            for item in module.items() {
                cancel.check()?;
                match item {
                    ItemView::ModuleDef(module) => modules.extend(module.body()),
                    ItemView::FnDef(function) if !function.is_native() => {
                        push_body(function.body(), &mut bodies, cancel)?;
                    }
                    ItemView::ImplBlock(block) => {
                        push_methods(block.methods(), &mut bodies, cancel)?
                    }
                    ItemView::TraitDef(trait_) => {
                        push_methods(trait_.methods(), &mut bodies, cancel)?
                    }
                    _ => {}
                }
            }
        }
        bodies.sort_unstable_by_key(|body| body.inside.start);
        let mut result = Self {
            bodies,
            has_parser_header_errors: false,
        };
        for diagnostic in parse.diagnostics() {
            cancel.check()?;
            if result.affects_header(diagnostic, true) {
                result.has_parser_header_errors = true;
                break;
            }
        }
        Ok(result)
    }

    fn affects_header(&self, diagnostic: &Diagnostic, parser: bool) -> bool {
        if diagnostic.severity != Severity::Error {
            return false;
        }
        if matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded { .. }) {
            return true;
        }
        let Some(span) = diagnostic.span else {
            return true;
        };
        let after = self
            .bodies
            .partition_point(|body| body.inside.start <= span.start);
        after == 0 || !self.bodies[after - 1].contains(span, parser)
    }
}

#[derive(Debug)]
struct ExecutableBody {
    inside: Span,
    close: Span,
}

impl ExecutableBody {
    fn contains(&self, span: Span, parser: bool) -> bool {
        // Missing syntax just before a real closing brace is reported at that brace's
        // token, because the parser points at the next token before consuming it.
        (span.start < self.inside.end && span.end <= self.inside.end)
            || (parser && span == self.close)
    }
}

fn push_methods<'a>(
    methods: impl Iterator<Item = Ast<'a, MethodDef>>,
    bodies: &mut Vec<ExecutableBody>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for method in methods {
        cancel.check()?;
        if !method.is_native() {
            push_body(method.body(), bodies, cancel)?;
        }
    }
    Ok(())
}

fn push_body(
    body: Option<Ast<'_, BlockExpr>>,
    bodies: &mut Vec<ExecutableBody>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    if let Some(body) = body
        && let Some(body) = balanced_body(body.into(), cancel)?
    {
        bodies.push(body);
    }
    Ok(())
}

fn balanced_body(
    block: NodeRef<'_>,
    cancel: &CancellationToken,
) -> Result<Option<ExecutableBody>, Cancelled> {
    let (Some(open), Some(close)) = (block.first_token(), block.last_token()) else {
        return Ok(None);
    };
    if open.lexical_kind() != TokenKind::LBrace || close.lexical_kind() != TokenKind::RBrace {
        return Ok(None);
    }
    let mut expected = Vec::new();
    let mut tokens = block.tokens();
    while let Some(token) = tokens.next() {
        cancel.check()?;
        match token.lexical_kind() {
            TokenKind::LBrace => expected.push(TokenKind::RBrace),
            TokenKind::LParen => expected.push(TokenKind::RParen),
            TokenKind::LBracket => expected.push(TokenKind::RBracket),
            TokenKind::FormatStart => expected.push(TokenKind::FormatEnd),
            TokenKind::FormatOpen => expected.push(TokenKind::FormatClose),
            closing @ (TokenKind::RBrace
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::FormatEnd
            | TokenKind::FormatClose) => {
                if expected.pop() != Some(closing) || (expected.is_empty() && tokens.len() != 0) {
                    return Ok(None);
                }
            }
            _ => {}
        }
    }
    let close = close.span();
    Ok(expected.is_empty().then_some(ExecutableBody {
        inside: Span::new(open.span().end, close.start),
        close,
    }))
}
