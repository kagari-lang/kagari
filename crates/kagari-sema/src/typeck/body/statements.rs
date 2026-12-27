//! Check bindings, assignments and discarded expressions in lexical order.
//! Updates local type/writeability environments while
//! recording statement child facts in the shared type table.

use crate::typeck::{BodyTypeEnv, body::BodyChecker, completion, interfaces};
use kagari_base::{
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::hir::{
    expr::{ExprKind, ops::BinaryOp},
    ids::{BlockId, ExprId, StmtId},
    stmt::StmtKind,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};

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
                    self.type_table.solving_binding_annotation = self.mode.is_solving();
                    let annotation = self.annotation(ty);
                    self.type_table.solving_binding_annotation = false;
                    if annotation.has_infer() {
                        self.binding_targets
                            .entry(*initializer)
                            .or_insert_with(|| annotation.clone());
                    }
                    annotation
                });
                if let Some(reference) = ty {
                    self.forward_annotation(*reference, *initializer);
                }
                let initializer_ty =
                    self.infer_expr_with_coercion(*initializer, env, annotation.as_ref());
                let local_ty = self
                    .inference
                    .deep_resolve(&annotation.unwrap_or_else(|| initializer_ty.clone()));
                let local_ty = self
                    .diverging_pattern_context(*pattern, &local_ty)
                    .unwrap_or(local_ty);
                if ty.is_none() {
                    interfaces::validate_type(
                        &local_ty,
                        self.declarations,
                        self.aggregates,
                        self.lowered.module.stmt_span(stmt_id),
                        self.diagnostics,
                        self.cancel,
                    );
                    self.validate_value_application(
                        *initializer,
                        &local_ty,
                        self.lowered.module.stmt_span(stmt_id),
                    );
                }
                self.record_binding_reports(*pattern, *initializer);
                let Ok(completes) = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *initializer,
                    self.cancel,
                ) else {
                    return;
                };
                if completes && self.conflicts(&local_ty, &initializer_ty) {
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
                    self.check_binding_else(*block, env);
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
                    );
                }
                match target_ty {
                    Some(expected)
                        if completes && !shifting && self.conflicts(&expected, &value_ty) =>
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
            StmtKind::Expr(expr) => {
                let _ = self.infer_expr_type(*expr, env);
            }
        }
    }

    fn check_binding_else(&mut self, block: BlockId, env: &BodyTypeEnv) {
        let result = self.infer_block_types(block, &mut env.clone());
        if !self.stop_requested() && !result.is_never() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::BindingElseMustDiverge)
                    .with_span(self.lowered.module.block_span(block)),
            );
        }
    }
}
