//! Validate constant initializer dependencies with visiting/done states.
//! Reports invalid references and cycles before constant evaluation consumes the graph.

use crate::{
    builtin::surface,
    declarations::Declarations,
    resolver::resolved::ResolvedNames,
    typeck::{
        TopLevelTypeIndex, const_budget::ConstBudget, const_eval::local_reference,
        diagnostics::expr_diagnostic_span, table::TypeTable,
    },
    types::TyExt,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::{
    collections::HashMap,
    hir::{
        expr::{
            ExprKind,
            ops::{BinaryOp, PrefixOp},
        },
        ids::{ConstId, ExprId},
        item::Item,
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use smallvec::SmallVec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConstVisitState {
    Visiting,
    Done,
}

/// Immutable checked inputs used to validate one module's constant initializers.
pub(super) struct ConstValidationInputs<'a> {
    pub declarations: &'a Declarations,
    pub lowered: &'a LoweredModule,
    pub names: &'a ResolvedNames,
    pub top_level_index: &'a TopLevelTypeIndex,
    pub type_table: &'a TypeTable,
    pub cancel: &'a CancellationToken,
}

pub(super) fn validate_const_initializers(
    inputs: ConstValidationInputs<'_>,
    diagnostics: &mut SmallVec<[Diagnostic; 4]>,
    budget: &mut ConstBudget,
) {
    let ConstValidationInputs {
        declarations,
        lowered,
        names,
        top_level_index,
        type_table,
        cancel,
    } = inputs;

    struct ConstValidator<'a> {
        declarations: &'a Declarations,
        lowered: &'a LoweredModule,
        names: &'a ResolvedNames,
        top_level_index: &'a TopLevelTypeIndex,
        type_table: &'a TypeTable,
        cancel: &'a CancellationToken,
        diagnostics: &'a mut SmallVec<[Diagnostic; 4]>,
        states: HashMap<ConstId, ConstVisitState>,
        budget: &'a mut ConstBudget,
    }

    impl ConstValidator<'_> {
        fn validate_const(&mut self, const_id: ConstId) {
            if self.budget.exhausted || self.cancel.check().is_err() {
                return;
            }
            match self.states.get(&const_id) {
                Some(ConstVisitState::Done) => return,
                Some(ConstVisitState::Visiting) => {
                    let const_item = self.lowered.module.constant(const_id);
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::ConstCycle {
                            const_name: const_item.name.clone(),
                        })
                        .with_span(self.lowered.module.item_site(Item::Const(const_id)).full),
                    );
                    return;
                }
                None => {}
            }

            let initializer = self.lowered.module.const_initializer(const_id);
            let span = expr_diagnostic_span(&self.lowered.module, initializer);
            if !self.budget.enter(span, self.diagnostics) {
                return;
            }
            self.validate_const_inner(const_id, initializer);
            self.budget.leave();
        }

        fn validate_const_inner(&mut self, const_id: ConstId, initializer: ExprId) {
            self.states.insert(const_id, ConstVisitState::Visiting);
            let const_item = self.lowered.module.constant(const_id);
            // An unresolved head supplies no storage evidence. Keep checking
            // the initializer for independent errors such as dependency cycles.
            if let Some(const_ty) = self.top_level_index.consts.get(&const_id)
                && !matches!(
                    const_ty.kind(),
                    TyKind::Error | TyKind::Unknown | TyKind::Infer(_)
                )
                && !supports_const_type(const_ty)
            {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidConstInitializer {
                        const_name: const_item.name.clone(),
                        reason: format!(
                            "const type `{}` is heap-backed; const supports value types only",
                            self.declarations.display_type(const_ty)
                        ),
                    })
                    .with_span(self.lowered.module.item_site(Item::Const(const_id)).full),
                );
                self.states.insert(const_id, ConstVisitState::Done);
                return;
            }

            // The root was charged before checking whether its type is const-safe.
            self.validate_const_expr_inner(const_id, initializer);
            if self.budget.exhausted || self.cancel.check().is_err() {
                return;
            }
            let const_item = self.lowered.module.constant(const_id);
            if let (Some(declared), Some(actual)) = (
                self.top_level_index.consts.get(&const_id),
                self.type_table.expr_type(initializer),
            ) && declared.conflicts_with(&actual)
            {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidConstInitializer {
                        const_name: const_item.name.clone(),
                        reason: format!(
                            "expected `{}`, found `{}`",
                            self.declarations.display_type(declared),
                            self.declarations.display_type(&actual)
                        ),
                    })
                    .with_span(expr_diagnostic_span(&self.lowered.module, initializer)),
                );
            }
            self.states.insert(const_id, ConstVisitState::Done);
        }

        fn validate_const_expr(&mut self, owner: ConstId, expr_id: ExprId) {
            if self.cancel.check().is_err() {
                return;
            }
            let span = expr_diagnostic_span(&self.lowered.module, expr_id);
            if !self.budget.enter(span, self.diagnostics) {
                return;
            }
            self.validate_const_expr_inner(owner, expr_id);
            self.budget.leave();
        }

        fn validate_const_expr_inner(&mut self, owner: ConstId, expr_id: ExprId) {
            if self.cancel.check().is_err() {
                return;
            }
            let expr = self.lowered.module.expr(expr_id);
            match &expr.kind {
                ExprKind::Literal(_) => {}
                ExprKind::Name { .. } => {
                    let Some(id) =
                        local_reference(self.declarations, self.names, self.type_table, expr_id)
                    else {
                        self.emit_invalid_const(
                            owner,
                            expr_id,
                            "const initializer must use literals or other consts",
                        );
                        return;
                    };

                    self.validate_const(id);
                    if !self.top_level_index.consts.contains_key(&id) {
                        self.emit_invalid_const(
                            owner,
                            expr_id,
                            "const initializer references an unresolved const type",
                        );
                    }
                }
                ExprKind::Cast { expr, .. } => {
                    self.validate_const_expr(owner, *expr);
                    if !matches!(((self.type_table.expr_type(*expr)).as_ref().map(|ty| ty.kind()), (self.type_table.expr_type(expr_id)).as_ref().map(|ty| ty.kind())), (Some(TyKind::Builtin(a)), Some(TyKind::Builtin(b))) if a.can_cast_to(*b))
                    {
                        self.emit_invalid_const(owner, expr_id, "unsupported constant cast");
                    }
                }
                ExprKind::Prefix { op, expr } => {
                    self.validate_const_expr(owner, *expr);

                    let Some(expr_ty) = self.type_table.expr_type(*expr) else {
                        self.emit_invalid_const(
                            owner,
                            expr_id,
                            "const initializer has unknown operand type",
                        );
                        return;
                    };

                    let supported = match op {
                        PrefixOp::Neg => surface::supports_unary_negation(&expr_ty),
                        PrefixOp::Not => {
                            expr_ty == Ty::builtin(BuiltinType::Bool)
                                || matches!((expr_ty).kind(), TyKind::Builtin(b) if b.integer_layout().is_some())
                        }
                    };
                    if !supported {
                        self.emit_invalid_const(
                            owner,
                            expr_id,
                            "unsupported unary const expression",
                        );
                    }
                }
                ExprKind::Binary { lhs, op, rhs } => {
                    self.validate_const_expr(owner, *lhs);
                    self.validate_const_expr(owner, *rhs);

                    let lhs_ty = self.type_table.expr_type(*lhs);
                    let rhs_ty = self.type_table.expr_type(*rhs);
                    if !supports_const_binary(op, lhs_ty.as_ref(), rhs_ty.as_ref()) {
                        self.emit_invalid_const(
                            owner,
                            expr_id,
                            "unsupported binary const expression",
                        );
                    }
                }
                ExprKind::Tuple(elements) | ExprKind::Array { elements, .. } => {
                    for element in elements.iter() {
                        self.validate_const_expr(owner, element);
                    }
                }
                ExprKind::StructInit { fields, base, .. } => {
                    for field in fields.iter() {
                        self.validate_const_expr(owner, field.value);
                    }
                    if let Some(base) = base {
                        self.validate_const_expr(owner, *base);
                    }
                }
                _ => self.emit_invalid_const(
                    owner,
                    expr_id,
                    "unsupported const initializer expression",
                ),
            }
        }

        fn emit_invalid_const(&mut self, owner: ConstId, expr_id: ExprId, reason: &'static str) {
            if self.budget.exhausted || self.cancel.check().is_err() {
                return;
            }
            let const_item = self.lowered.module.constant(owner);
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidConstInitializer {
                    const_name: const_item.name.clone(),
                    reason: reason.to_owned(),
                })
                .with_span(expr_diagnostic_span(&self.lowered.module, expr_id)),
            );
        }
    }

    fn supports_const_binary(op: &BinaryOp, lhs: Option<&Ty>, rhs: Option<&Ty>) -> bool {
        match (op, lhs, rhs) {
            (
                BinaryOp::BitAnd
                | BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::Shl
                | BinaryOp::Shr,
                Some(left),
                Some(right),
            ) => {
                matches!((left.kind(), right.kind()), (TyKind::Builtin(a), TyKind::Builtin(b))
                    if a.integer_layout().is_some() && b.integer_layout().is_some()
                        && (matches!(op, BinaryOp::Shl | BinaryOp::Shr) || a == b))
            }
            (
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem,
                Some(lhs),
                Some(rhs),
            ) => surface::supports_arithmetic(lhs, rhs),
            (BinaryOp::Eq | BinaryOp::NotEq, Some(lhs), Some(rhs)) => lhs == rhs,
            (BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge, Some(lhs), Some(rhs)) => {
                surface::supports_ordering(lhs, rhs)
            }
            (BinaryOp::AndAnd | BinaryOp::OrOr, Some(left), Some(right)) => matches!(
                (left.kind(), right.kind()),
                (
                    TyKind::Builtin(BuiltinType::Bool),
                    TyKind::Builtin(BuiltinType::Bool)
                )
            ),
            _ => false,
        }
    }

    fn supports_const_type(ty: &Ty) -> bool {
        surface::supports_const_type(ty)
    }

    let mut validator = ConstValidator {
        declarations,
        lowered,
        names,
        top_level_index,
        type_table,
        cancel,
        diagnostics,
        states: HashMap::default(),
        budget,
    };
    for const_item in &lowered.module.headers.consts {
        if validator.budget.exhausted || cancel.check().is_err() {
            break;
        }
        validator.validate_const(const_item.id);
    }
}
