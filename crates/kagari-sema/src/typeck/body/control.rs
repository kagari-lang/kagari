//! Callable returns and lexical loop targets for control-flow expressions.

use crate::{
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, ClosureReturn, LoopResult, LoopValue},
        completion,
    },
    types::TyExt,
};
use kagari_base::cancellation::Cancelled;
use kagari_hir::hir::{
    expr::{Condition, ExprKind},
    ids::{BlockId, BodyOwner, ExprId, HirOwner, PatternId},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{scalar::BuiltinType, ty::Ty};

impl BodyChecker<'_> {
    pub(super) fn check_return(&mut self, id: ExprId, expr: Option<ExprId>, env: &mut BodyTypeEnv) {
        let expected = self.expected_return.clone();
        let found = expr.map_or(Ty::builtin(BuiltinType::Unit), |expr| {
            self.infer_expr_with_coercion(expr, env, Some(&expected))
        });
        if expr.is_some_and(|value| {
            self.type_table
                .expr_type_ref(value)
                .is_some_and(|ty| ty.is_never())
        }) {
            return;
        }
        let span = expr.map_or_else(
            || self.lowered.module.expr_span(id),
            |value| self.value_span(value),
        );
        let mismatch = self.conflicts(&found, &self.expected_return);
        if mismatch {
            let mut diagnostic = Diagnostic::error(DiagnosticKind::ReturnTypeMismatch {
                function_name: self.function_name.to_string(),
                expected: self.declarations.display_type(&self.expected_return),
                found: self.declarations.display_type(&found),
            })
            .with_span(span);
            // Closures share the enclosing HIR owner but have a separate result contract.
            if self.closure_returns.is_empty()
                && let HirOwner::Body(BodyOwner::Function(id)) = id.owner()
                && let Some(ty) = self.lowered.module.headers.functions[id.index()].return_type
            {
                diagnostic = diagnostic.with_related(self.lowered.module.type_ref_span(ty));
            }
            self.diagnostics.push(diagnostic);
        }
        if let Some(returns) = self.closure_returns.last_mut() {
            returns.push(ClosureReturn {
                ty: found,
                span,
                reported: mismatch.then(|| self.expected_return.clone()),
            });
        }
    }

    pub(super) fn infer_loop(
        &mut self,
        body: BlockId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        self.loop_results
            .push(LoopResult::Expression(Box::new(LoopValue {
                expected: expected.cloned(),
                breaks: Vec::new(),
            })));
        self.infer_block_contents(body, env, None);
        let Some(LoopResult::Expression(target)) = self.loop_results.pop() else {
            unreachable!("active loop")
        };
        let mut result: Option<Ty> = None;
        if !target.breaks.is_empty() {
            let Ok(reached) = completion::block_reachability(
                &self.lowered.module,
                self.names,
                self.type_table,
                body,
                self.cancel,
            ) else {
                self.stopped = true;
                return Ty::unknown();
            };
            for (id, ty) in target.breaks {
                if !reached(id) {
                    continue;
                }
                if let Some(context) = expected.or(result.as_ref()) {
                    if self.conflicts(&ty, context) {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::BreakValueTypeMismatch {
                                expected: self.declarations.display_type(context),
                                found: self.declarations.display_type(&ty),
                            })
                            .with_span(self.lowered.module.expr_span(id)),
                        );
                    } else {
                        self.constrain_types(context, &ty);
                    }
                }
                if let Some(previous) = &mut result {
                    previous.recover_from(&ty);
                } else {
                    result = Some(ty);
                }
            }
        }
        result.unwrap_or_else(|| Ty::builtin(BuiltinType::Never))
    }

    pub(super) fn check_break(
        &mut self,
        id: ExprId,
        operand: Option<ExprId>,
        env: &mut BodyTypeEnv,
    ) {
        let expected = match self.loop_results.last() {
            Some(LoopResult::Expression(value)) => value.expected.clone(),
            _ => None,
        };
        let ty = operand.map_or(Ty::builtin(BuiltinType::Unit), |value| {
            self.infer_expr_type_expected(value, env, expected.as_ref())
        });
        let span = self.lowered.module.expr_span(id);
        match self.loop_results.last_mut() {
            None => self
                .diagnostics
                .push(Diagnostic::error(DiagnosticKind::BreakOutsideLoop).with_span(span)),
            Some(LoopResult::UnitOnly) if operand.is_some() => self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::BreakValueOutsideLoopExpression).with_span(span),
            ),
            Some(LoopResult::Expression(target)) if !ty.is_never() => target.breaks.push((id, ty)),
            _ => {}
        }
    }

    pub(super) fn check_branch_condition(
        &mut self,
        condition: Condition,
        context: &'static str,
        env: &mut BodyTypeEnv,
        success: &mut BodyTypeEnv,
    ) -> Result<bool, Cancelled> {
        match condition {
            Condition::Expr(expr) => self.check_condition_type(expr, context, env),
            Condition::Binding {
                pattern,
                initializer,
            } => {
                let ty = self.infer_expr_type(initializer, env);
                self.check_pattern(pattern, &ty, success);
                Ok(!ty.is_never())
            }
        }
    }

    pub(super) fn check_while(
        &mut self,
        condition: Condition,
        body: BlockId,
        env: &mut BodyTypeEnv,
    ) {
        let mut body_env = env.clone();
        if self
            .check_branch_condition(condition, "while", env, &mut body_env)
            .is_err()
        {
            return;
        }
        self.check_unit_loop(body, &mut body_env);
    }

    pub(super) fn check_for(
        &mut self,
        pattern: PatternId,
        iterable: ExprId,
        body: BlockId,
        env: &mut BodyTypeEnv,
    ) {
        let iterable_ty = self.infer_expr_type(iterable, env);
        let element_ty = if iterable_ty.is_never() {
            Ty::unknown()
        } else if let ExprKind::Range {
            start,
            end: Some(end),
            inclusive: true,
        } = self.lowered.module.expr(iterable).kind
            && matches!(self.lowered.module.expr(end).kind, ExprKind::Missing)
        {
            // Recover the binding for body diagnostics without selecting an
            // iteration protocol for a range that cannot be constructed.
            start
                .and_then(|id| self.type_table.expr_type(id))
                .unwrap_or_else(Ty::unknown)
        } else if let Some(element) = self.infer_iteration(iterable, &iterable_ty) {
            element
        } else {
            if !iterable_ty.is_unresolved() {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidForIterable {
                        type_name: self.declarations.display_type(&iterable_ty),
                    })
                    .with_span(self.lowered.module.expr_span(iterable)),
                );
            }
            return;
        };
        let mut body_env = env.clone();
        self.check_pattern(pattern, &element_ty, &mut body_env);
        if !self
            .names
            .pattern_is_irrefutable(&self.lowered.module.nodes, pattern)
        {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                    expected: "irrefutable for binding".into(),
                    found: "refutable pattern".into(),
                })
                .with_span(self.lowered.module.pattern_span(pattern)),
            );
        }

        self.check_unit_loop(body, &mut body_env);
    }

    fn check_unit_loop(&mut self, body: BlockId, env: &mut BodyTypeEnv) {
        self.loop_results.push(LoopResult::UnitOnly);
        self.infer_block_contents(body, env, None);
        self.loop_results.pop();
    }
}
