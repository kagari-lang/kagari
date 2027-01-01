//! Infer branch results before committing implicit interface conversions.

use crate::{
    typeck::{
        BodyTypeEnv,
        body::{
            BodyChecker, Continuation, Expression, Operand, Step, Value, solving::inference_hint,
        },
        completion,
    },
    types::TyExt,
};
use kagari_hir::hir::{
    expr::{Condition, ExprKind, MatchArms},
    ids::{BlockId, ExprId},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{scalar::BuiltinType, ty::Ty};

mod exhaustiveness;

#[cfg(test)]
mod tests;

pub(super) struct IfJoin {
    condition_normal: bool,
    then_branch: BlockId,
    then_ty: Ty,
    else_context: Option<Ty>,
}

impl<'a> BodyChecker<'a> {
    pub(super) fn step_if(
        &mut self,
        condition: Condition,
        then_branch: BlockId,
        else_branch: Option<ExprId>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Step<'a> {
        // Only bindings are in scope across branches, not the growing set of
        // expressions already visited in earlier conditions of an else-if chain.
        let mut then_env = BodyTypeEnv {
            self_type: env.self_type.clone(),
            params: env.params.clone(),
            locals: env.locals.clone(),
            local_writeability: env.local_writeability.clone(),
            exprs: Default::default(),
        };
        let Ok(condition_normal) = self.check_branch_condition(condition, "if", env, &mut then_env)
        else {
            self.stopped = true;
            return Step::Done(Value::Checked(Ty::unknown()));
        };
        let then_ty = self.infer_block_types_expected(then_branch, &mut then_env, expected);
        let Some(id) = else_branch else {
            return Step::Done(Value::Composed(
                Ty::builtin(BuiltinType::Unit),
                condition_normal,
            ));
        };
        let mut else_context = expected.cloned();
        if condition_normal && !then_ty.is_never() {
            let hint = inference_hint(&then_ty);
            if let Some(context) = &mut else_context {
                context.recover_from(&hint);
            } else {
                else_context = Some(hint);
            }
        }
        let join = IfJoin {
            condition_normal,
            then_branch,
            then_ty,
            else_context,
        };
        if matches!(self.lowered.module.expr(id).kind, ExprKind::If { .. }) {
            return Step::Descend(
                Expression {
                    id,
                    expected: join.else_context.clone(),
                },
                Continuation::Else(join),
            );
        }
        let ty = self.infer_expr_type_expected(id, env, join.else_context.as_ref());
        let normal = self.operand_completes(id, &ty);
        let (ty, normal) = self.finish_if(join, Operand { id, ty, normal }, env);
        Step::Done(Value::Composed(ty, normal))
    }

    pub(super) fn finish_if(
        &mut self,
        join: IfJoin,
        otherwise: Operand,
        env: &BodyTypeEnv,
    ) -> (Ty, bool) {
        let IfJoin {
            condition_normal,
            then_branch,
            mut then_ty,
            else_context,
        } = join;
        let else_ty =
            self.apply_interface_coercion(otherwise.id, otherwise.ty, else_context.as_ref(), env);
        if !condition_normal {
            return (Ty::unknown(), false);
        }
        if then_ty.is_never() {
            return (else_ty, otherwise.normal);
        }
        if otherwise.normal && self.conflicts(&then_ty, &else_ty) {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::IfBranchTypeMismatch {
                    expected: self.declarations.display_type(&then_ty),
                    found: self.declarations.display_type(&else_ty),
                })
                .with_span(self.value_span(otherwise.id))
                .with_related(self.block_value_span(then_branch)),
            );
        } else if otherwise.normal {
            // Unify unresolved constructor payloads without converting values.
            self.constrain_types(&then_ty, &else_ty);
            then_ty.recover_from(&else_ty);
            if !then_ty.is_unresolved()
                && let Some(tail) = self.lowered.module.block(then_branch).tail_expr()
            {
                self.refine_standard_tail(tail, &then_ty);
            }
        }
        (then_ty, true)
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
        let scrutinee_completes = self.operand_completes(scrutinee, &scrutinee_ty);
        let scrutinee_ty = if scrutinee_completes {
            scrutinee_ty
        } else {
            Ty::builtin(BuiltinType::Never)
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
            let found =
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
            completing.push((arm.expr, found));
        }
        if !self.mode.is_solving() && self.diagnostics.len() == before_arms {
            self.check_enum_coverage(expression, scrutinee, &scrutinee_ty, arms);
        }
        let Some(result) = hint else {
            return Ty::builtin(BuiltinType::Unit);
        };

        let mut established = None;
        for (expr, found) in completing {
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
                    self.refine_standard_tail(expr, &result);
                }
            }
        }
        result
    }
}
