//! Body-owned construction state and mandatory semantic-fact validation.

mod completion;
mod expr;
mod host;
mod structure;

use crate::source::elaborate::{
    ElaborationError,
    model::{
        CallableBody, CheckedBody, CheckedCapture, CheckedExpr, CheckedExprKind, OperationId,
        ValueBinding,
    },
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::{expr::ExprKind, ids::ExprId};
use kagari_sema::{
    aggregates::CatalogView,
    compile_input::{
        body::{BodyRoot, CheckedBodyInput, bindings::BindingId, flow::BodyCompletion},
        environment::CheckedEnvironment,
    },
    resolver::resolved::ResolvedName,
};
use kagari_types::ty::Ty;

/// Prepares callable metadata without traversing the root's executable body.
/// Only `finish` expands operations; async factories need just the metadata.
pub(in crate::source) struct Builder<'a, 'c> {
    input: CheckedBodyInput<'a>,
    environment: CheckedEnvironment<'a>,
    catalog: &'c CatalogView<'a>,
    completion: BodyCompletion<'a>,
    cancel: &'c CancellationToken,
    body: CheckedBody,
}

impl<'a, 'c> Builder<'a, 'c> {
    pub(in crate::source) fn new(
        input: CheckedBodyInput<'a>,
        catalog: &'c CatalogView<'a>,
        cancel: &'c CancellationToken,
    ) -> Result<Self, ElaborationError> {
        let mut builder = Self {
            input,
            environment: input.environment(),
            catalog,
            completion: input.completion(),
            cancel,
            body: CheckedBody {
                key: input.key(),
                root: input.root(),
                callable: None,
                captures: Vec::new(),
                cell_locals: Default::default(),
                operations: Vec::new(),
                values: Default::default(),
                results: Default::default(),
                blocks: Default::default(),
                statements: Default::default(),
                places: Default::default(),
                patterns: Default::default(),
            },
        };
        builder.prepare_callable()?;
        Ok(builder)
    }

    pub(in crate::source) fn callable(&self) -> Option<&CallableBody> {
        self.body.callable.as_ref()
    }

    pub(in crate::source) fn captured_bindings(&self) -> &[CheckedCapture] {
        &self.body.captures
    }

    fn prepare_callable(&mut self) -> Result<(), ElaborationError> {
        self.check()?;
        if let Some(closure) = self.input.key().closure {
            self.body.captures = self.captures(closure)?;
            let span = self.require(
                self.input.expression_span(closure),
                None,
                "missing callable span",
            )?;
            let source = self.require(
                self.input.expression(closure),
                Some(span),
                "missing callable node",
            )?;
            let (is_async, is_block) = match source.kind {
                ExprKind::Closure { is_async, .. } => (is_async, false),
                ExprKind::AsyncBlock { .. } => (true, true),
                _ => return Err(self.error(Some(span), "nested root is not callable")),
            };
            let facts = self.require(
                self.input.expression_facts(closure),
                Some(span),
                "missing callable facts",
            )?;
            let ty = self.valid_type(
                self.require(facts.ty, Some(span), "missing callable type")?,
                Some(span),
            )?;
            let parameters = self
                .require(
                    self.input.closure_parameters(),
                    Some(span),
                    "missing callable parameters",
                )?
                .iter()
                .map(|parameter| self.local(parameter.local, span))
                .collect::<Result<_, _>>()?;
            self.body.callable = Some(CallableBody {
                span,
                ty,
                is_async,
                is_block,
                parameters,
            });
        }
        self.check()
    }

    pub(in crate::source) fn finish(mut self) -> Result<CheckedBody, ElaborationError> {
        self.check()?;
        match self.input.root() {
            BodyRoot::Block(id) => self.block(id)?,
            BodyRoot::Expression(id) => {
                self.expression(id)?;
            }
        }
        self.check()?;
        Ok(self.body)
    }

    fn captures(&mut self, closure: ExprId) -> Result<Vec<CheckedCapture>, ElaborationError> {
        let captures = self.require(
            self.input
                .captures(closure, self.cancel)
                .map_err(|_| ElaborationError::Cancelled)?,
            self.input.expression_span(closure),
            "missing captured binding contract",
        )?;
        let mut result = Vec::with_capacity(captures.len());
        for capture in captures {
            self.check()?;
            let ty = self.valid_type(capture.ty, Some(capture.span))?;
            let mutable = capture.writeability.is_var();
            let by_cell = matches!(capture.id, BindingId::Local(_)) && mutable;
            if let BindingId::Local(id) = capture.id
                && by_cell
            {
                self.body.cell_locals.insert(id);
            }
            result.push(CheckedCapture {
                id: capture.id,
                name: capture.name.to_owned(),
                span: capture.span,
                ty,
                mutable,
                by_cell,
            });
        }
        Ok(result)
    }

    fn value_binding(
        &self,
        resolved: &ResolvedName,
        span: Span,
    ) -> Result<ValueBinding, ElaborationError> {
        if let Some(binding) = BindingId::from_resolution(resolved) {
            self.require(
                self.input.binding(binding),
                Some(span),
                "missing lexical binding contract",
            )?;
            return Ok(ValueBinding::Lexical(binding));
        }
        let declaration = self.require(
            self.environment.static_declaration(resolved),
            Some(span),
            "name is not a checked runtime value location",
        )?;
        Ok(ValueBinding::Static(declaration.clone()))
    }

    fn completes(&mut self, id: ExprId) -> Result<bool, ElaborationError> {
        let result = self
            .completion
            .expression(id, self.cancel)
            .map_err(|_| ElaborationError::Cancelled)?;
        self.require(
            result,
            self.input.expression_span(id),
            "foreign completion expression",
        )
    }

    fn check(&self) -> Result<(), ElaborationError> {
        self.cancel.check().map_err(|_| ElaborationError::Cancelled)
    }

    fn error(&self, span: Option<Span>, reason: &'static str) -> ElaborationError {
        ElaborationError::InvalidInput { span, reason }
    }

    fn require<T>(
        &self,
        value: Option<T>,
        span: Option<Span>,
        reason: &'static str,
    ) -> Result<T, ElaborationError> {
        value.ok_or_else(|| self.error(span, reason))
    }

    fn valid_type(&self, ty: Ty, span: Option<Span>) -> Result<Ty, ElaborationError> {
        if ty.is_unresolved() {
            Err(self.error(span, "unresolved type in executable operation"))
        } else {
            Ok(ty)
        }
    }

    fn value_type(&self, id: ExprId) -> Result<Ty, ElaborationError> {
        let span = self.input.expression_span(id);
        let facts = self.require(self.input.expression_facts(id), span, "foreign expression")?;
        self.valid_type(
            self.require(facts.ty, span, "missing expression type")?,
            span,
        )
    }

    fn append(&mut self, source: ExprId, span: Span, ty: Ty, kind: CheckedExprKind) -> OperationId {
        let id = OperationId(self.body.operations.len());
        self.body.operations.push(CheckedExpr {
            source,
            span,
            ty,
            kind,
        });
        id
    }
}
