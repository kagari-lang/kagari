//! Infer branch results before committing implicit interface conversions.

use crate::{
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, solving::inference_hint},
        completion,
    },
    types::TyExt,
};
use kagari_hir::hir::{
    expr::{Condition, MatchArms},
    ids::{BlockId, ExprId},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{scalar::BuiltinType, ty::Ty};

mod exhaustiveness;

#[cfg(test)]
mod tests;

impl BodyChecker<'_> {
    pub(super) fn infer_if_type(
        &mut self,
        condition: &Condition,
        then_branch: BlockId,
        else_branch: Option<ExprId>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let mut then_env = env.clone();
        let condition_completes = match condition {
            Condition::Expr(expr) => {
                let Ok(completes) = self.check_condition_type(*expr, "if", env) else {
                    return Ty::unknown();
                };
                completes
            }
            Condition::Binding {
                pattern,
                initializer,
            } => {
                let ty = self.infer_expr_type(*initializer, env);
                self.check_pattern(*pattern, &ty, &mut then_env);
                let Ok(completes) = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *initializer,
                    self.cancel,
                ) else {
                    return Ty::unknown();
                };
                completes
            }
        };
        let mut then_ty = self.infer_block_types_expected(then_branch, &mut then_env, expected);
        match else_branch {
            Some(else_expr) => {
                let Ok(then_completes) = completion::block_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    then_branch,
                    self.cancel,
                ) else {
                    return Ty::unknown();
                };
                let mut else_context = expected.cloned();
                if condition_completes && then_completes {
                    if let Some(context) = &mut else_context {
                        context.recover_from(&inference_hint(&then_ty));
                    } else {
                        else_context = Some(inference_hint(&then_ty));
                    }
                }
                let else_ty = self.infer_expr_with_coercion(else_expr, env, else_context.as_ref());
                let Ok(else_completes) = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    else_expr,
                    self.cancel,
                ) else {
                    return Ty::unknown();
                };
                if !condition_completes {
                    Ty::unknown()
                } else {
                    if !then_completes {
                        then_ty = else_ty;
                    } else if else_completes && self.conflicts(&then_ty, &else_ty) {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::IfBranchTypeMismatch {
                                expected: self.declarations.display_type(&then_ty),
                                found: self.declarations.display_type(&else_ty),
                            })
                            .with_span(self.value_span(else_expr))
                            .with_related(self.block_value_span(then_branch)),
                        );
                    } else if else_completes {
                        // Unify unresolved constructor payloads without converting values.
                        self.constrain_types(&then_ty, &else_ty);
                        then_ty.recover_from(&else_ty);
                        if !then_ty.is_unresolved()
                            && let Some(tail) = self.lowered.module.block(then_branch).tail_expr()
                        {
                            self.refine_standard_tail(tail, &then_ty, &mut then_env);
                        }
                    }
                    then_ty
                }
            }
            None if condition_completes => Ty::builtin(BuiltinType::Unit),
            None => Ty::unknown(),
        }
    }

    pub(super) fn infer_match_type(
        &mut self,
        expression: ExprId,
        scrutinee: ExprId,
        arms: MatchArms<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let scrutinee_ty = self.infer_expr_type(scrutinee, env);
        let Ok(scrutinee_completes) = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            scrutinee,
            self.cancel,
        ) else {
            return Ty::unknown();
        };
        let scrutinee_ty = if scrutinee_completes {
            scrutinee_ty
        } else {
            Ty::unknown()
        };
        let before_arms = self.diagnostics.len();
        let mut reachable = scrutinee_completes;
        let mut hint: Option<Ty> = None;
        let mut completing = Vec::new();
        for arm in arms.iter() {
            if self.interrupted() {
                return Ty::unknown();
            }
            let sibling = hint.as_ref().filter(|_| reachable).map(inference_hint);
            let context = expected.or(sibling.as_ref());
            let (found, arm_env) =
                self.infer_match_arm_type(&arm, &scrutinee_ty, env, context, expected.is_some());
            if !reachable {
                continue;
            }
            let Ok(can_continue) = completion::match_arm_can_continue(
                &self.lowered.module,
                self.names,
                self.type_table,
                &arm,
                self.cancel,
            ) else {
                return Ty::unknown();
            };
            reachable = can_continue;
            let Ok(completes) = completion::match_arm_can_complete(
                &self.lowered.module,
                self.names,
                self.type_table,
                &arm,
                self.cancel,
            ) else {
                return Ty::unknown();
            };
            if !completes {
                continue;
            }
            // Contextual literals and unresolved constructors can use earlier facts.
            // Do not replace those facts with an interface chosen from a partial join.
            if let Some(hint) = &mut hint {
                hint.recover_from(&found);
            } else {
                hint = Some(found.clone());
            }
            completing.push((arm.expr, found, arm_env));
        }
        if !self.mode.is_solving() && self.diagnostics.len() == before_arms {
            self.check_enum_coverage(expression, scrutinee, &scrutinee_ty, arms);
        }
        let Some(result) = hint else {
            return Ty::builtin(BuiltinType::Unit);
        };

        let mut established = None;
        for (expr, found, mut arm_env) in completing {
            if self.conflicts(&found, &result) {
                let mut diagnostic = Diagnostic::error(DiagnosticKind::MatchArmTypeMismatch {
                    expected: self.declarations.display_type(&result),
                    found: self.declarations.display_type(&found),
                })
                .with_span(self.value_span(expr));
                if let Some(previous) = established {
                    diagnostic = diagnostic.with_related(self.value_span(previous));
                }
                self.diagnostics.push(diagnostic);
            } else {
                // Recovery can assemble a result from several partial arms. Only
                // attribute it to an earlier arm that supplied the complete type.
                if established.is_none() && found == result {
                    established = Some(expr);
                }
                self.constrain_types(&found, &result);
                if !result.is_unresolved() {
                    self.refine_standard_tail(expr, &result, &mut arm_env);
                }
            }
        }
        result
    }
}
