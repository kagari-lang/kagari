//! Authored provenance and static initializer evidence collected before optimization.
//!
//! Reload compares only static expressions. Library projection uses the same
//! local checked facts for templates without extending reload protection.

use super::visit_derived;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
    span::Span,
};
use kagari_hir::hir::ids::{BodyOwner, StaticId};
use kagari_sema::{
    CheckedAnalysis, resolver::resolved::ResolvedName, semantic::signatures::FunctionImplementation,
};
use kagari_syntax::{lexer::lex_with_cancellation, token::TokenKind};
use kagari_types::ty::Ty;

mod facts;
pub(in crate::source) mod library;
mod order;
#[cfg(test)]
mod tests;

/// An exact non-trivia lexeme. String contents, escapes and raw delimiters survive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::source) struct SourceToken {
    pub kind: TokenKind,
    pub text: String,
}

/// Half-open positions in a body's non-trivia tokens, not source offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::source) struct TokenRange {
    pub start: usize,
    pub end: usize,
}

/// Role of a local checked fact; references never request callee-body comparison.
/// Calls retain target IDs and type arguments; signatures retain parameter/result
/// types. Trait/protocol facts retain receiver/interface types when available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::source) enum FactKind {
    Reference,
    Type,
    Call,
    FunctionValue,
    TraitCall,
    Signature,
    Protocol,
    Member,
    Construction,
    DeclaredCoercion,
    BoundCoercion,
    IntrinsicCoercion,
    InterfaceUpcast,
    AssociatedConstant,
    Closure,
    AsyncClosure,
    AsyncBlock,
    Await,
    Capture,
    Binding,
}

/// Checked input at a token range, without executable slots.
/// Bindings/captures use `related` ranges within the same body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::source) struct SourceFact {
    pub site: TokenRange,
    pub kind: FactKind,
    pub targets: Vec<DefinitionId>,
    pub types: Vec<Ty>,
    pub related: Vec<TokenRange>,
}

/// Authored body category, also used by exact source inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceBodyKind {
    Function,
    AsyncFunction,
    Constant,
    StaticInitializer,
    Native,
    Required,
}

/// Checked body owner. Only static initializers carry tokens and local facts in reload records.
/// For `static val N: i32 = ((helper()));`, tokens cover `((helper()))`, and
/// the call fact names `helper` without retaining or traversing its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::source) struct SourceBody {
    pub declaration: DefinitionId,
    pub kind: SourceBodyKind,
    pub tokens: Vec<SourceToken>,
    pub initializer: Option<TokenRange>,
    pub facts: Vec<SourceFact>,
}

/// Static declaration whose own initializer expression is frozen across reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::source) struct SourceInitializer {
    pub declaration: DefinitionId,
}

/// Complete checked body inventory and static-only comparison roots.
///
/// Compiler admission collects these records from each checked module. Update
/// lowering validates them against the emitted inventory.
///
/// For `static val N: i32 = helper();`, the initializer records the call to
/// `helper`, while the helper's own body remains outside the comparison roots.
/// Revisions use the same canonical declaration names, while the checked program
/// continues to own the exact source and lowering used to collect the evidence.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in crate::source) struct SourceEvidence {
    /// Checked declarations, with local expression evidence only for static initializers.
    pub bodies: Vec<SourceBody>,
    /// Static declarations whose initializer expressions participate in update checks.
    pub initializers: Vec<SourceInitializer>,
}

impl DefinitionReferences for SourceEvidence {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for body in &self.bodies {
            check_cancel(cancel)?;
            visit(&body.declaration)?;
            for fact in &body.facts {
                check_cancel(cancel)?;
                for target in &fact.targets {
                    check_cancel(cancel)?;
                    visit(target)?;
                }
                fact.types.visit_definition_ids(visit, cancel)?;
            }
        }
        for initializer in &self.initializers {
            check_cancel(cancel)?;
            visit(&initializer.declaration)?;
        }
        Ok(())
    }
}

struct BodyBuilder {
    owner: BodyOwner,
    span: Span,
    token_spans: Vec<Span>,
    body: SourceBody,
}

impl BodyBuilder {
    fn site(&self, span: Span) -> TokenRange {
        TokenRange {
            start: self
                .token_spans
                .partition_point(|token| token.end <= span.start),
            end: self
                .token_spans
                .partition_point(|token| token.start < span.end),
        }
    }

    fn fact(
        &mut self,
        span: Span,
        kind: FactKind,
        targets: Vec<DefinitionId>,
        types: Vec<Ty>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.body
            .fact(self.site(span), kind, targets, types, cancel)
    }
}

impl SourceBody {
    fn empty(declaration: DefinitionId, kind: SourceBodyKind) -> Self {
        Self {
            declaration,
            kind,
            tokens: Vec::new(),
            initializer: None,
            facts: Vec::new(),
        }
    }

    fn fact(
        &mut self,
        site: TokenRange,
        kind: FactKind,
        targets: Vec<DefinitionId>,
        types: Vec<Ty>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        if targets.len() > 4096
            || types.len() > 4096
            || types.iter().any(|ty| !ty.within_wire_limits())
        {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        check_cancel(cancel)?;
        self.facts.push(SourceFact {
            site,
            kind,
            targets,
            types,
            related: vec![],
        });
        Ok(())
    }
}

fn definition(
    module: &CheckedAnalysis,
    name: ResolvedName,
) -> Result<DefinitionId, DefinitionReferenceError> {
    module
        .declarations
        .definition(name)
        .cloned()
        .ok_or(DefinitionReferenceError::InvalidContract)
}

fn provenance(
    module: &CheckedAnalysis,
    name: ResolvedName,
    kind: SourceBodyKind,
    cancel: &CancellationToken,
) -> Result<SourceBody, DefinitionReferenceError> {
    check_cancel(cancel)?;
    Ok(SourceBody::empty(definition(module, name)?, kind))
}

fn builder(
    module: &CheckedAnalysis,
    owner: BodyOwner,
    name: ResolvedName,
    kind: SourceBodyKind,
    span: Span,
    retain_tokens: bool,
    cancel: &CancellationToken,
) -> Result<BodyBuilder, DefinitionReferenceError> {
    let text = module
        .lowered
        .source
        .text()
        .get(span.start..span.end)
        .ok_or(DefinitionReferenceError::InvalidContract)?;
    check_cancel(cancel)?;
    let lexed =
        lex_with_cancellation(text, cancel).map_err(|_| DefinitionReferenceError::Cancelled)?;
    let mut tokens = Vec::new();
    let mut token_spans = Vec::new();
    for token in lexed {
        if matches!(
            token.kind,
            TokenKind::Whitespace
                | TokenKind::LineComment
                | TokenKind::BlockComment
                | TokenKind::Eof
        ) {
            continue;
        }
        check_cancel(cancel)?;
        if retain_tokens {
            tokens.push(SourceToken {
                kind: token.kind,
                text: text[token.span.start..token.span.end].to_owned(),
            });
        }
        token_spans.push(Span {
            start: span.start + token.span.start,
            end: span.start + token.span.end,
        });
    }
    let initializer = TokenRange {
        start: 0,
        end: tokens.len(),
    };
    Ok(BodyBuilder {
        owner,
        span,
        token_spans,
        body: SourceBody {
            declaration: definition(module, name)?,
            kind,
            tokens,
            initializer: (kind == SourceBodyKind::StaticInitializer).then_some(initializer),
            facts: vec![],
        },
    })
}

/// Collect checked body identities and static expressions without following callees.
/// Missing identities/ranges, cancellation and excessive fact shape fail atomically.
pub(in crate::source) fn collect(
    module: &CheckedAnalysis,
    cancel: &CancellationToken,
) -> Result<SourceEvidence, DefinitionReferenceError> {
    let hir = &module.lowered.module;
    let mut result = SourceEvidence::default();
    for function in &hir.headers.functions {
        let typed = module
            .typed
            .signatures()
            .function(function.id)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let kind = match &typed.implementation {
            FunctionImplementation::Native => SourceBodyKind::Native,
            FunctionImplementation::Script if function.is_async => SourceBodyKind::AsyncFunction,
            FunctionImplementation::Script => SourceBodyKind::Function,
            FunctionImplementation::Required => SourceBodyKind::Required,
        };
        result.bodies.push(provenance(
            module,
            ResolvedName::Function(function.id),
            kind,
            cancel,
        )?);
    }
    visit_derived(module, cancel, |_, implementation, _| {
        for target in implementation.methods.values() {
            result
                .bodies
                .push(SourceBody::empty(target.clone(), SourceBodyKind::Function));
        }
        Ok(())
    })?;
    for item in &hir.headers.consts {
        result.bodies.push(provenance(
            module,
            ResolvedName::Const(item.id),
            SourceBodyKind::Constant,
            cancel,
        )?);
    }
    collect_statics(
        module,
        result,
        hir.headers.statics.iter().map(|item| item.id),
        cancel,
    )
}

pub(in crate::source) fn collect_statics(
    module: &CheckedAnalysis,
    mut result: SourceEvidence,
    selected: impl IntoIterator<Item = StaticId>,
    cancel: &CancellationToken,
) -> Result<SourceEvidence, DefinitionReferenceError> {
    let hir = &module.lowered.module;
    let mut builders = Vec::new();
    for id in selected {
        check_cancel(cancel)?;
        let initializer = hir
            .static_initializer_span(id)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let body = builder(
            module,
            BodyOwner::Static(id),
            ResolvedName::Static(id),
            SourceBodyKind::StaticInitializer,
            initializer,
            true,
            cancel,
        )?;
        check_cancel(cancel)?;
        result.initializers.push(SourceInitializer {
            declaration: body.body.declaration.clone(),
        });
        builders.push(body);
    }
    facts::collect(module, &mut builders, cancel)?;
    result
        .bodies
        .extend(builders.into_iter().map(|body| body.body));
    result.canonical_order(cancel)?;
    Ok(result)
}
