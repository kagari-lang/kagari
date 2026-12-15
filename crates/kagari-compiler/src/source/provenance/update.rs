//! Authored provenance and static initializer evidence collected before optimization.
//!
//! Reload compares only static expressions. Library projection uses the same
//! local checked facts for templates without extending reload protection.

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
    span::Span,
};
use kagari_hir::{
    collections::HashMap,
    hir::ids::{BodyOwner, HirOwner},
};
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

/// Authored owner. In reload records, only static initializers carry tokens and checked local facts.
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

/// Complete authored body inventory and static-only comparison roots.
///
/// Compiler admission collects these records from each checked module under a
/// shared budget. Update lowering validates them against the emitted inventory.
///
/// For `static val N: i32 = helper();`, the initializer records the call to
/// `helper`, while the helper's own body remains outside the comparison roots.
/// Revisions use the same canonical declaration names, while the checked program
/// continues to own the exact source and lowering used to collect the evidence.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in crate::source) struct SourceEvidence {
    /// Authored declarations, with local expression evidence only for static initializers.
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

/// One bounded source collection, shared across a publication's modules.
pub(in crate::source) struct SourceBudget<'a> {
    cancel: &'a CancellationToken,
    records: usize,
    bytes: usize,
}

impl<'a> SourceBudget<'a> {
    pub(in crate::source) fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            records: 1_000_000,
            bytes: 64 * 1024 * 1024,
        }
    }

    fn charge(&mut self, records: usize, bytes: usize) -> Result<(), DefinitionReferenceError> {
        check_cancel(self.cancel)?;
        self.records = self
            .records
            .checked_sub(records)
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .ok_or(DefinitionReferenceError::LimitExceeded)?;
        Ok(())
    }
}

struct BodyBuilder {
    owner: HirOwner,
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
        budget: &mut SourceBudget<'_>,
    ) -> Result<(), DefinitionReferenceError> {
        if targets.len() > 4096
            || types.len() > 4096
            || types.iter().any(|ty| !ty.within_wire_limits())
        {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        budget.charge(1 + targets.len() + types.len(), 0)?;
        self.body.facts.push(SourceFact {
            site: self.site(span),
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
    budget: &mut SourceBudget<'_>,
) -> Result<SourceBody, DefinitionReferenceError> {
    budget.charge(1, 0)?;
    Ok(SourceBody {
        declaration: definition(module, name)?,
        kind,
        tokens: vec![],
        initializer: None,
        facts: vec![],
    })
}

fn builder(
    module: &CheckedAnalysis,
    owner: BodyOwner,
    name: ResolvedName,
    kind: SourceBodyKind,
    span: Span,
    retain_tokens: bool,
    budget: &mut SourceBudget<'_>,
) -> Result<BodyBuilder, DefinitionReferenceError> {
    let text = module
        .lowered
        .source
        .text()
        .get(span.start..span.end)
        .ok_or(DefinitionReferenceError::InvalidContract)?;
    // Bound lexer allocation as well as retained spelling before lexing.
    budget.charge(1, text.len())?;
    let lexed = lex_with_cancellation(text, budget.cancel)
        .map_err(|_| DefinitionReferenceError::Cancelled)?;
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
        budget.charge(1, 0)?;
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
        owner: HirOwner::Body(owner),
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

/// Collect authored identities and static expressions without following callees.
/// Missing identities/ranges, cancellation and budget exhaustion fail atomically.
pub(in crate::source) fn collect(
    module: &CheckedAnalysis,
    budget: &mut SourceBudget<'_>,
) -> Result<SourceEvidence, DefinitionReferenceError> {
    let hir = &module.lowered.module;
    let mut result = SourceEvidence::default();
    for function in &hir.headers.functions {
        let typed = module
            .typed
            .signatures()
            .functions()
            .iter()
            .find(|typed| typed.id == function.id)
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
            budget,
        )?);
    }
    for item in &hir.headers.consts {
        result.bodies.push(provenance(
            module,
            ResolvedName::Const(item.id),
            SourceBodyKind::Constant,
            budget,
        )?);
    }
    let mut builders = Vec::new();
    for item in &hir.headers.statics {
        let initializer = hir
            .static_initializer_span(item.id)
            .ok_or(DefinitionReferenceError::InvalidContract)?;
        let body = builder(
            module,
            BodyOwner::Static(item.id),
            ResolvedName::Static(item.id),
            SourceBodyKind::StaticInitializer,
            initializer,
            true,
            budget,
        )?;
        budget.charge(1, 0)?;
        result.initializers.push(SourceInitializer {
            declaration: body.body.declaration.clone(),
        });
        builders.push(body);
    }
    if !builders.is_empty() {
        let owners: HashMap<_, _> = builders
            .iter()
            .enumerate()
            .map(|(index, body)| (body.owner, index))
            .collect();
        facts::collect(module, &owners, &mut builders, budget)?;
    }
    result
        .bodies
        .extend(builders.into_iter().map(|body| body.body));
    result.canonical_order(budget.cancel)?;
    Ok(result)
}
