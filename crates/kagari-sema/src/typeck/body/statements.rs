//! Check bindings, assignments, returns and loop control in lexical order.
//! Updates local type/writeability environments and loop result constraints while
//! recording statement child facts in the shared type table.

use crate::{
    typeck::{
        BodyTypeEnv, applications,
        body::{BodyChecker, ClosureReturn, LoopResult},
        completion, interfaces,
        ty::{TypeContext, display_type, resolve_type_in},
    },
    types::TyExt,
};
use kagari_base::{
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::hir::{
    expr::{Condition, ExprKind, ops::BinaryOp},
    ids::{BlockId, BodyOwner, ExprId, HirOwner, StmtId},
    stmt::StmtKind,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::mem;

impl<'a> BodyChecker<'a> {
    pub(super) fn block_value_span(&self, block: BlockId) -> Span {
        let module = &self.lowered.module;
        module
            .block(block)
            .tail_expr()
            .map_or_else(|| module.block_span(block), |tail| module.expr_span(tail))
    }

    pub(super) fn value_span(&self, expr: ExprId) -> Span {
        let module = &self.lowered.module;
        match module.expr(expr).kind {
            ExprKind::Block(block) => self.block_value_span(block),
            _ => module.expr_span(expr),
        }
    }

    pub(super) fn check_stmt(&mut self, stmt_id: StmtId, env: &mut BodyTypeEnv) {
        if !self.checkpoint() {
            return;
        }
        let stmt = self.lowered.module.stmt(stmt_id);
        match &stmt.kind {
            StmtKind::Function(_) | StmtKind::Static(_) => {}
            StmtKind::Binding {
                pattern,
                writeability,
                ty,
                initializer,
                else_block,
            } => {
                let annotation = ty.map(|ty| {
                    self.prepare_annotation_holes(ty);
                    let context = TypeContext {
                        declarations: self.declarations,
                        generics: &env.generics,
                        self_type: None,
                        implementation: None,
                    };
                    let resolved = resolve_type_in(
                        &self.lowered.module,
                        ty,
                        context,
                        self.type_table,
                        self.cancel,
                    );
                    if resolved.contains_projection() {
                        applications::validate(
                            applications::ApplicationContext {
                                declarations: Some(self.declarations),
                                catalog: self.aggregates,
                                receiver: None,
                            },
                            &resolved,
                            &env.generic_bounds,
                            self.lowered.module.type_ref_span(ty),
                            self.diagnostics,
                            self.cancel,
                        );
                    }
                    let resolved = self.normalize_in_scope(
                        &resolved,
                        env,
                        self.lowered.module.type_ref_span(ty),
                    );
                    if resolved.is_unresolved() {
                        self.diagnostics.push(context.unknown_type(
                            &self.lowered.module,
                            ty,
                            DiagnosticKind::UnknownTypeAnnotation {
                                type_name: display_type(&self.lowered.module, ty),
                            },
                            self.cancel,
                        ));
                    }
                    resolved
                });
                let initializer_ty =
                    self.infer_expr_with_coercion(*initializer, env, annotation.as_ref());
                let local_ty = self
                    .inference
                    .deep_resolve(&annotation.unwrap_or_else(|| initializer_ty.clone()));
                let local_ty = self
                    .diverging_pattern_context(*pattern, &local_ty)
                    .unwrap_or(local_ty);
                interfaces::validate_type(
                    &local_ty,
                    self.declarations,
                    self.aggregates,
                    self.lowered.module.stmt_span(stmt_id),
                    self.diagnostics,
                    self.cancel,
                );
                applications::validate(
                    applications::ApplicationContext {
                        declarations: Some(self.declarations),
                        catalog: self.aggregates,
                        receiver: None,
                    },
                    &local_ty,
                    &env.generic_bounds,
                    self.lowered.module.stmt_span(stmt_id),
                    self.diagnostics,
                    self.cancel,
                );
                let Ok(completes) = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *initializer,
                    self.cancel,
                ) else {
                    return;
                };
                if completes && local_ty.conflicts_with(&initializer_ty) {
                    let mut diagnostic =
                        Diagnostic::error(DiagnosticKind::AssignmentTypeMismatch {
                            expected: self.declarations.display_type(&local_ty),
                            found: self.declarations.display_type(&initializer_ty),
                        })
                        .with_span(self.value_span(*initializer));
                    if let Some(annotation) = ty {
                        diagnostic =
                            diagnostic.with_related(self.lowered.module.type_ref_span(*annotation));
                    }
                    self.diagnostics.push(diagnostic);
                }
                if let Some(block) = else_block {
                    let reachable = completes
                        && !self
                            .names
                            .pattern_is_irrefutable(&self.lowered.module.nodes, *pattern);
                    self.check_binding_else(*block, env, reachable);
                }
                self.check_declaration_pattern(
                    *pattern,
                    &local_ty,
                    *writeability,
                    else_block.is_none(),
                    env,
                );
            }
            StmtKind::Assign { target, value, op } => {
                let target_ty = self.resolve_assignment_target_type(*target, env);
                let target_completes = completion::place_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *target,
                    self.cancel,
                )
                .unwrap_or_else(|_| {
                    self.stopped = true;
                    false
                });
                // Write permission does not erase the known target type needed by
                // contextual inference and tooling after an invalid assignment.
                let shifting = matches!(op, Some(BinaryOp::Shl | BinaryOp::Shr));
                let expected_ty = (!shifting)
                    .then(|| self.type_table.place_type(*target))
                    .flatten()
                    .filter(|_| target_completes);
                let value_ty = self.infer_expr_with_coercion(*value, env, expected_ty.as_ref());
                let Ok(completes) = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *value,
                    self.cancel,
                ) else {
                    return;
                };
                // Only the final selected field is written; its receiver may come from a getter.
                if op.is_some()
                    && self
                        .type_table
                        .place_field(*target)
                        .and_then(DefinitionId::parent)
                        .and_then(DefinitionId::kind)
                        == Some(DefinitionKind::HostType)
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::CompoundAssignmentToHostField)
                            .with_span(self.lowered.module.place_span(*target)),
                    );
                    return;
                }
                let completes = completes && target_completes;
                if completes && let (Some(op), Some(expected)) = (op, &target_ty) {
                    self.infer_binary_type(
                        *op,
                        *value,
                        Some(expected.clone()),
                        Some(value_ty.clone()),
                        env,
                    );
                }
                match target_ty {
                    Some(expected)
                        if completes && !shifting && expected.conflicts_with(&value_ty) =>
                    {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::AssignmentTypeMismatch {
                                expected: self.declarations.display_type(&expected),
                                found: self.declarations.display_type(&value_ty),
                            })
                            .with_span(self.value_span(*value))
                            .with_related(self.lowered.module.place_span(*target)),
                        )
                    }
                    None => {
                        let reason = self.assignment_target_error_reason(*target, env);
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::InvalidAssignmentTarget { reason })
                                .with_span(self.lowered.module.place_span(*target)),
                        );
                    }
                    _ => {}
                }
            }
            StmtKind::Return { expr } => {
                let expected = self.expected_return.clone();
                let found = expr.map_or(Ty::builtin(BuiltinType::Unit), |expr| {
                    self.infer_expr_with_coercion(expr, env, Some(&expected))
                });
                if let Some(expr) = expr {
                    let Ok(completes) = completion::expr_can_complete(
                        &self.lowered.module,
                        self.names,
                        self.type_table,
                        *expr,
                        self.cancel,
                    ) else {
                        return;
                    };
                    if !completes {
                        return;
                    }
                }
                let span = expr.map_or_else(
                    || self.lowered.module.stmt_span(stmt_id),
                    |value| self.value_span(value),
                );
                let mismatch = found.conflicts_with(&self.expected_return);
                if mismatch {
                    let mut diagnostic = Diagnostic::error(DiagnosticKind::ReturnTypeMismatch {
                        function_name: self.function_name.to_string(),
                        expected: self.declarations.display_type(&self.expected_return),
                        found: self.declarations.display_type(&found),
                    })
                    .with_span(span);
                    // Closures share the enclosing HIR owner but have a separate result contract.
                    if self.closure_returns.is_empty()
                        && let HirOwner::Body(BodyOwner::Function(id)) = stmt_id.owner()
                        && let Some(ty) =
                            self.lowered.module.headers.functions[id.index()].return_type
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
            StmtKind::While { condition, body } => {
                let mut body_env = env.clone();
                match condition {
                    Condition::Expr(expr) => {
                        if self.check_condition_type(*expr, "while", env).is_err() {
                            return;
                        }
                    }
                    Condition::Binding {
                        pattern,
                        initializer,
                    } => {
                        let ty = self.infer_expr_type(*initializer, env);
                        self.check_pattern(*pattern, &ty, &mut body_env);
                    }
                }
                self.loop_depth += 1;
                self.loop_results.push(LoopResult::Statement);
                let _ = self.infer_block_types(*body, &mut body_env);
                self.loop_results.pop();
                self.loop_depth -= 1;
            }
            StmtKind::Loop { body } => {
                self.loop_depth += 1;
                self.loop_results.push(LoopResult::Statement);
                let _ = self.infer_block_types(*body, env);
                self.loop_results.pop();
                self.loop_depth -= 1;
            }
            StmtKind::For {
                pattern,
                iterable,
                body,
            } => {
                let iterable_ty = self.infer_expr_type(*iterable, env);
                let Some(element_ty) = self.infer_iteration(*iterable, &iterable_ty, env) else {
                    if !iterable_ty.is_unresolved() {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::InvalidForIterable {
                                type_name: self.declarations.display_type(&iterable_ty),
                            })
                            .with_span(self.lowered.module.expr_span(*iterable)),
                        );
                    }
                    return;
                };
                let mut body_env = env.clone();
                self.check_pattern(*pattern, &element_ty, &mut body_env);
                if !self
                    .names
                    .pattern_is_irrefutable(&self.lowered.module.nodes, *pattern)
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::PatternTypeMismatch {
                            expected: "irrefutable for binding".into(),
                            found: "refutable pattern".into(),
                        })
                        .with_span(self.lowered.module.pattern_span(*pattern)),
                    );
                }
                self.loop_depth += 1;
                self.loop_results.push(LoopResult::Statement);
                let _ = self.infer_block_types(*body, &mut body_env);
                self.loop_results.pop();
                self.loop_depth -= 1;
            }
            StmtKind::Break => {
                if self.loop_depth == 0 {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::BreakOutsideLoop)
                            .with_span(self.lowered.module.stmt_span(stmt_id)),
                    );
                } else {
                    self.record_loop_break_type(
                        Ty::builtin(BuiltinType::Unit),
                        false,
                        self.lowered.module.stmt_span(stmt_id),
                    );
                }
            }
            StmtKind::BreakValue(value) => {
                let context = match self.loop_results.last() {
                    Some(LoopResult::Expression(value)) => {
                        value.expected.as_ref().or(value.found.as_ref()).cloned()
                    }
                    _ => None,
                };
                let ty = self.infer_expr_type_expected(*value, env, context.as_ref());
                if self.loop_depth == 0 {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::BreakOutsideLoop)
                            .with_span(self.lowered.module.stmt_span(stmt_id)),
                    );
                } else {
                    self.record_loop_break_type(ty, true, self.lowered.module.stmt_span(stmt_id));
                }
            }
            StmtKind::Continue => {
                if self.loop_depth == 0 {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::ContinueOutsideLoop)
                            .with_span(self.lowered.module.stmt_span(stmt_id)),
                    );
                }
            }
            StmtKind::Expr(expr) => {
                let _ = self.infer_expr_type(*expr, env);
            }
        }
    }

    fn check_binding_else(&mut self, block: BlockId, env: &BodyTypeEnv, reachable: bool) {
        // Isolate just the enclosing value loop. Loops introduced inside the block
        // still infer their own results, and statement-loop restrictions still apply.
        let enclosing = self
            .loop_results
            .last_mut()
            .filter(|target| !reachable && matches!(target, LoopResult::Expression(_)))
            .map(|target| mem::replace(target, LoopResult::UnreachableExpression));
        let result = self.infer_block_types(block, &mut env.clone());
        if let Some(enclosing) = enclosing {
            *self.loop_results.last_mut().expect("enclosing value loop") = enclosing;
        }
        if !self.stop_requested() && !result.is_never() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::BindingElseMustDiverge)
                    .with_span(self.lowered.module.block_span(block)),
            );
        }
    }

    pub(super) fn record_loop_break_type(&mut self, ty: Ty, has_value: bool, span: Span) {
        match self.loop_results.last().cloned() {
            Some(LoopResult::Statement) => {
                if has_value {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::BreakValueOutsideLoopExpression)
                            .with_span(span),
                    );
                }
            }
            Some(LoopResult::Expression(value)) => {
                if let Some(expected) = value.expected.as_ref().or(value.found.as_ref())
                    && ty.conflicts_with(expected)
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::BreakValueTypeMismatch {
                            expected: self.declarations.display_type(expected),
                            found: self.declarations.display_type(&ty),
                        })
                        .with_span(span),
                    );
                }
                if let Some(LoopResult::Expression(value)) = self.loop_results.last_mut() {
                    if let Some(previous) = &mut value.found {
                        previous.recover_from(&ty);
                    } else {
                        value.found = Some(ty);
                    }
                }
            }
            Some(LoopResult::UnreachableExpression) | None => {}
        }
    }
}
