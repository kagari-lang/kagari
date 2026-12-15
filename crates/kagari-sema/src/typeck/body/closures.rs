//! Callable boundaries and type inference for closures and async blocks.

use crate::{
    typeck::{
        BodyTypeEnv, asynchronous as async_types,
        body::{BodyChecker, ClosureReturn},
        completion,
        ty::{TypeContext, resolve_type_in},
    },
    types::TyExt,
};
use kagari_hir::hir::{
    expr::{ClosureParams, ExprKind},
    ids::ExprId,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::mem;

impl BodyChecker<'_> {
    /// Infers a closure/async block in its own return, loop and async context.
    ///
    /// Restores the enclosing context even after cancellation; `finish` rejects
    /// the stopped checker's temporary facts rather than publishing recovery types.
    pub(super) fn infer_closure(
        &mut self,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let (params, body, is_async, is_block) = match self.lowered.module.expr(expr_id).kind {
            ExprKind::Closure {
                params,
                body,
                is_async,
            } => (params, body, is_async, false),
            ExprKind::AsyncBlock { body } => (ClosureParams::empty(expr_id), body, true, true),
            _ => unreachable!("capturing body"),
        };
        let name = if is_block { "async block" } else { "closure" };

        let expected_params = match (expected.filter(|_| !is_block)).map(Ty::kind) {
            Some(TyKind::Function { params, .. }) => Some(params.as_slice()),
            _ => None,
        };
        let expected_result = if is_block {
            expected
        } else {
            match expected.map(Ty::kind) {
                Some(TyKind::Function { result, .. }) => Some(result.as_ref()),
                _ => None,
            }
        };
        let expected_result = if is_async {
            expected_result.and_then(|ty| async_types::future_output(self.declarations, ty))
        } else {
            expected_result
        };
        let mut closure_env = env.clone();
        let mut param_types = Vec::with_capacity(params.len());
        for (index, param) in params.iter().enumerate() {
            let ty = if let Some(annotation) = param.ty {
                self.prepare_annotation_holes(annotation);
                resolve_type_in(
                    &self.lowered.module,
                    annotation,
                    TypeContext {
                        declarations: self.declarations,
                        generics: &env.generics,
                        self_type: None,
                        implementation: None,
                    },
                    self.type_table,
                    self.cancel,
                )
            } else if let Some(ty) = expected_params.and_then(|types| types.get(index)) {
                if self.is_direct() && ty.is_unresolved() {
                    self.require_inference();
                    return Ty::unknown();
                }
                ty.clone()
            } else if self.is_direct() {
                self.require_inference();
                return Ty::unknown();
            } else if self.mode.uses_inference() {
                self.inference_variable(expr_id, 128 + index)
            } else {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::ExpectedType)
                        .with_span(self.lowered.module.local_span(param.local)),
                );
                Ty::unknown()
            };
            self.type_table.insert_local(param.local, ty.clone());

            closure_env.locals.insert(param.local, ty.clone());
            param_types.push(ty);
        }
        let old_async = mem::replace(&mut self.async_body, is_async);
        let old_return = mem::replace(
            &mut self.expected_return,
            expected_result.cloned().unwrap_or(Ty::unknown()),
        );
        let old_loop_depth = mem::replace(&mut self.loop_depth, 0);
        let old_loop_results = mem::take(&mut self.loop_results);
        let old_name = mem::replace(&mut self.function_name, name);
        self.closure_returns.push(Vec::new());
        let mut next_report = self.diagnostics.len();
        let body_result = self.infer_expr_with_coercion(body, &mut closure_env, expected_result);
        let returns = self.closure_returns.pop().expect("closure return context");
        let completes = match completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            body,
            self.cancel,
        ) {
            Ok(completes) => completes,
            Err(_) => {
                self.stopped = true;
                // Only a temporary fallback, not evidence of semantic divergence.
                // Continue through context restoration; `finish` rejects these facts.
                false
            }
        };
        let (mut result, mut established) = if completes {
            (body_result, Some(self.value_span(body)))
        } else if let Some(expected) =
            expected_result.filter(|ty| !matches!(ty.kind(), TyKind::Unknown))
        {
            (expected.clone(), None)
        } else if let Some(first) = returns.first() {
            (first.ty.clone(), Some(first.span))
        } else {
            (self.inference_variable(expr_id, 2), None)
        };
        if !completes && returns.is_empty() {
            self.inference.defer_never(&result);
            if matches!((result).kind(), TyKind::Unknown) {
                result = Ty::builtin(BuiltinType::Never);
            }
        }
        for ClosureReturn {
            ty: returned,
            span,
            reported,
        } in returns
        {
            if result.conflicts_with(&returned) {
                // Contextual checking may already have reported this exact
                // conflict. Enrich that report in its original order. Traverse
                // in return order since constructor refinement can remove earlier
                // inference diagnostics and invalidate saved vector indices.
                if reported.as_ref() == Some(&result) {
                    if let Some(related) = established
                        && let Some((index, prior)) = self
                            .diagnostics
                            .iter_mut()
                            .enumerate()
                            .skip(next_report)
                            .find(|(_, d)| {
                                d.span == Some(span)
                                    && matches!(d.kind, DiagnosticKind::ReturnTypeMismatch { .. })
                            })
                    {
                        *prior = prior.clone().with_related(related);
                        next_report = index + 1;
                    }
                    continue;
                }
                let mut diagnostic = Diagnostic::error(DiagnosticKind::ReturnTypeMismatch {
                    function_name: name.into(),
                    expected: self.declarations.display_type(&result),
                    found: self.declarations.display_type(&returned),
                })
                .with_span(span);
                if let Some(related) = established {
                    diagnostic = diagnostic.with_related(related);
                }
                self.diagnostics.push(diagnostic);
            } else {
                let partial = result.has_unknown() || result.has_error();
                result.recover_from(&returned);
                if partial || established.is_none() {
                    established = (returned == result).then_some(span);
                }
            }
        }
        self.async_body = old_async;
        self.function_name = old_name;
        self.expected_return = old_return;
        self.loop_depth = old_loop_depth;
        self.loop_results = old_loop_results;
        if is_async {
            result = async_types::future_type(self.declarations, result, self.cancel)
                .unwrap_or_else(|| {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::UnsupportedSyntax {
                            feature: "async requires core::future::Future",
                        })
                        .with_span(self.lowered.module.expr_span(expr_id)),
                    );
                    Ty::error()
                });
        }
        if is_block {
            result
        } else {
            Ty::new(TyKind::Function {
                params: param_types,
                result: Box::new(result),
            })
        }
    }
}
