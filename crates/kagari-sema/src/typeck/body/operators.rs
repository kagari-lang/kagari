//! Type arithmetic, comparison, indexing and condition operations.
//! Intrinsic scalar rules and declared operator protocols feed checked type/call facts;
//! invalid operands produce diagnostics without inventing executable operations.

use crate::{
    builtin::surface,
    language::{semantics as traits, semantics::callable_signature},
    typeck::{
        BodyTypeEnv, body::BodyChecker, completion, queries::SemaQueries, table::CallTarget,
        trait_solver::BODY_SEARCH_LIMITS,
    },
    types::{TyExt, TypeSubstitution},
};
use kagari_base::{cancellation::Cancelled, identity::DefinitionKind};
use kagari_hir::hir::{
    expr::{
        ExprKind,
        literal::LiteralKind,
        ops::{BinaryOp, PrefixOp},
    },
    ids::ExprId,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

impl BodyChecker<'_> {
    pub(super) fn infer_prefix_operator(
        &mut self,
        expr_id: ExprId,
        op: &PrefixOp,
        expr: &ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        if matches!(op, PrefixOp::Neg)
            && let ExprKind::Literal(literal) = &self.lowered.module.expr(*expr).kind
            && matches!(literal.kind, LiteralKind::Number | LiteralKind::Float)
        {
            let ty = self.infer_numeric_literal(expr_id, literal, expected, true);
            self.type_table.insert_expr(*expr, ty.clone());
            return ty;
        }
        let inner = self.infer_expr_type_expected(*expr, env, expected);
        let Ok(completes) = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            *expr,
            self.cancel,
        ) else {
            return Ty::unknown();
        };
        if completes {
            let protocol = match op {
                PrefixOp::Neg => Protocol::Neg,
                PrefixOp::Not => Protocol::Not,
            };
            if let Some(requested) = self.aggregates.language_trait(protocol)
                && let Some(result) = self.record_operator(expr_id, *expr, &inner, requested, env)
            {
                return result;
            }
        }
        match op {
            PrefixOp::Neg => {
                if completes
                    && !matches!((inner).kind(), TyKind::Unknown | TyKind::Error)
                    && !surface::supports_unary_negation(&inner)
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::UnaryOperandTypeMismatch {
                            operator: "-",
                            expected: "numeric".to_owned(),
                            found: self.declarations.display_type(&inner),
                        })
                        .with_span(self.lowered.module.expr_span(*expr)),
                    );
                }
                if completes { inner } else { Ty::unknown() }
            }
            PrefixOp::Not if completes && inner.is_integer() => inner,
            PrefixOp::Not => {
                if completes && inner.conflicts_with(&Ty::builtin(BuiltinType::Bool)) {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::UnaryOperandTypeMismatch {
                            operator: "!",
                            expected: "bool or integer".to_owned(),
                            found: self.declarations.display_type(&inner),
                        })
                        .with_span(self.lowered.module.expr_span(*expr)),
                    );
                }
                Ty::builtin(BuiltinType::Bool)
            }
        }
    }

    pub(super) fn infer_binary_operator(
        &mut self,
        expr_id: ExprId,
        lhs: &ExprId,
        op: &BinaryOp,
        rhs: &ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let arithmetic = match op {
            BinaryOp::Add => Some(Protocol::Add),
            BinaryOp::Sub => Some(Protocol::Sub),
            BinaryOp::Mul => Some(Protocol::Mul),
            BinaryOp::Div => Some(Protocol::Div),
            BinaryOp::Rem => Some(Protocol::Rem),
            BinaryOp::BitAnd => Some(Protocol::BitAnd),
            BinaryOp::BitOr => Some(Protocol::BitOr),
            BinaryOp::BitXor => Some(Protocol::BitXor),
            BinaryOp::Shl => Some(Protocol::Shl),
            BinaryOp::Shr => Some(Protocol::Shr),

            _ => None,
        };
        let numeric_context =
            expected.filter(|ty| arithmetic.is_some() && matches!((ty).kind(), TyKind::Builtin(_)));
        let lhs_ty = self.infer_expr_type_expected(*lhs, env, numeric_context);
        let Ok(lhs_completes) = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            *lhs,
            self.cancel,
        ) else {
            return Ty::unknown();
        };
        let lhs_ty = lhs_completes.then_some(lhs_ty);
        let rhs_context = if let Some(protocol) = arithmetic {
            lhs_ty.as_ref().and_then(|left| {
                if matches!(op, BinaryOp::Shl | BinaryOp::Shr)
                    && matches!((left).kind(), TyKind::Builtin(_) | TyKind::Infer(_))
                {
                    return None;
                }
                let inputs: Vec<_> = self
                    .trait_bounds_for(left, env)
                    .into_iter()
                    .filter(|bound| Protocol::from_definition(&bound.declaration) == Some(protocol))
                    .filter_map(|bound| bound.arguments.into_iter().next())
                    .collect();
                if inputs.is_empty()
                    && matches!((left).kind(), TyKind::Infer(_) | TyKind::Builtin(_))
                {
                    return (!matches!(op, BinaryOp::Shl | BinaryOp::Shr)).then(|| left.clone());
                }
                let first = inputs.first()?;
                inputs
                    .iter()
                    .all(|input| input == first)
                    .then(|| first.clone())
            })
        } else {
            match op {
                BinaryOp::AndAnd | BinaryOp::OrOr => Some(Ty::builtin(BuiltinType::Bool)),
                _ => lhs_ty.clone(),
            }
        };
        let rhs_ty = self.infer_expr_type_expected(*rhs, env, rhs_context.as_ref());
        let Ok(rhs_completes) = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            *rhs,
            self.cancel,
        ) else {
            return Ty::unknown();
        };
        if let (Some(protocol), Some(left)) = (arithmetic, lhs_ty.as_ref())
            && rhs_completes
            && let Some(mut requested) = self.aggregates.language_trait(protocol)
        {
            requested.arguments.push(rhs_ty.clone());
            if let Some(result) = self.record_operator(expr_id, *lhs, left, requested, env) {
                return result;
            }
        }
        if matches!(
            op,
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
        ) && let Some(left) = lhs_ty.as_ref()
            && !matches!((left).kind(), TyKind::Unknown | TyKind::Error)
            && rhs_completes
            && !left.conflicts_with(&rhs_ty)
            && let Some(requested) = self.aggregates.language_trait(Protocol::PartialOrd)
            && self
                .record_operator(expr_id, *lhs, left, requested, env)
                .is_some()
        {
            Ty::builtin(BuiltinType::Bool)
        } else {
            self.infer_binary_type(*op, *rhs, lhs_ty, rhs_completes.then_some(rhs_ty), env)
        }
    }

    pub(super) fn infer_index_operator(
        &mut self,
        expr_id: ExprId,
        receiver: &ExprId,
        index: &ExprId,
        env: &mut BodyTypeEnv,
    ) -> Ty {
        let receiver_ty = self.infer_expr_type(*receiver, env);
        let context = self.index_key_context(&receiver_ty, env);
        let index_ty = self.infer_expr_type_expected(*index, env, context.as_ref());
        let Ok(completes) = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            *receiver,
            self.cancel,
        ) else {
            return Ty::unknown();
        };
        if completes {
            // A builtin integer subscript reads the same fixed storage that
            // assignment writes. Keep protocol selection for other key types
            // and for elements that may be Never. Those have no result slot
            // and must still evaluate the index and trap on an empty array.
            if let TyKind::Array(element) = receiver_ty.kind()
                && index_ty.is_integer()
                && element.is_concrete()
                && !element.is_never()
            {
                return (**element).clone();
            }
            if let Some(mut requested) = self.aggregates.language_trait(Protocol::Index) {
                requested.arguments.push(index_ty.clone());
                if let Some(result) =
                    self.record_operator(expr_id, *receiver, &receiver_ty, requested, env)
                {
                    return result;
                }
            }
            self.checked_index_type(*index, &receiver_ty, &index_ty, expr_id, env)
                .unwrap_or(Ty::error())
        } else {
            Ty::unknown()
        }
    }

    pub(super) fn index_key_context(&self, receiver: &Ty, env: &BodyTypeEnv) -> Option<Ty> {
        let context = self
            .trait_bounds_for(receiver, env)
            .into_iter()
            .find(|bound| Protocol::from_definition(&bound.declaration) == Some(Protocol::Index))
            .and_then(|bound| bound.arguments.into_iter().next());
        if context.is_some() || !self.mode.is_solving() || !receiver.has_infer() {
            return context;
        }
        self.aggregates.index_key_for_inference(
            receiver,
            &env.generic_bounds,
            BODY_SEARCH_LIMITS,
            self.cancel,
        )
    }
}

impl<'a> BodyChecker<'a> {
    pub(super) fn callable_contract(&self, ty: &Ty, env: &BodyTypeEnv) -> Option<(NominalTy, Ty)> {
        let callable = self.aggregates.language_trait(Protocol::Fn)?;
        let mut candidates = self
            .trait_bounds_for(ty, env)
            .into_iter()
            .filter_map(|interface| {
                if interface.declaration != callable.declaration {
                    return None;
                }
                let (mut interface, output) = self.select_operator(ty, interface, env)?;
                interface.associated_types.insert(
                    self.declarations
                        .member(
                            &interface.declaration,
                            DefinitionKind::AssociatedType,
                            "Output",
                            0,
                        )
                        .cloned()?,
                    output,
                );
                let signature = callable_signature(&interface)?;
                Some((interface, signature))
            });
        let selected = candidates.next()?;
        if candidates.next().is_some() {
            None
        } else {
            Some(selected)
        }
    }

    pub(super) fn select_operator(
        &self,
        ty: &Ty,
        requested: NominalTy,
        env: &BodyTypeEnv,
    ) -> Option<(NominalTy, Ty)> {
        let interface = traits::select_intrinsic_application(
            &requested,
            ty,
            self.aggregates,
            &env.generic_bounds,
            self.cancel,
        )
        .or_else(|| {
            self.cancel.check().ok()?;
            // Inherited bounds may constrain different outputs of the same
            // application. Neither their order nor a partial request selects
            // between conflicting equalities.
            let mut candidates = self.trait_bounds_for(ty, env).into_iter().filter(|bound| {
                bound.declaration == requested.declaration && bound.arguments == requested.arguments
            });
            let mut selected = candidates.next()?;
            for bound in candidates {
                self.cancel.check().ok()?;
                for (member, output) in bound.associated_types {
                    if selected
                        .associated_types
                        .get(&member)
                        .is_some_and(|old| old != &output)
                    {
                        return None;
                    }
                    selected.associated_types.insert(member, output);
                }
            }
            selected.satisfies(&requested).then_some(selected)
        })?;
        let contract = self.queries().trait_signature(&interface.declaration)?;
        let method = contract.methods.first()?;
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        substitution.insert_receiver(contract.id.clone(), ty.clone());
        let result = self.normalize_header(
            &method
                .return_type
                .with_self(&contract.id, ty)
                .substitute(&substitution)
                .with_associated_types(&interface, ty),
        );
        Some((interface, result))
    }

    /// Operator syntax and explicit method calls retain the same trait identity.
    pub(super) fn record_operator(
        &mut self,
        site: ExprId,
        receiver: ExprId,
        ty: &Ty,
        requested: NominalTy,
        env: &BodyTypeEnv,
    ) -> Option<Ty> {
        let (interface, result) = self.select_operator(ty, requested, env)?;
        let method = self
            .queries()
            .trait_signature(&interface.declaration)?
            .methods
            .first()?
            .id
            .clone();
        self.type_table.insert_call(
            site,
            CallTarget::TraitMethod { method, interface },
            Some(receiver),
        );
        self.record_protocol_application(site, ty, result.clone());
        Some(result)
    }

    pub(super) fn infer_binary_type(
        &mut self,
        op: BinaryOp,
        rhs_expr: ExprId,
        lhs_ty: Option<Ty>,
        rhs_ty: Option<Ty>,
        env: &BodyTypeEnv,
    ) -> Ty {
        let produces_operands = lhs_ty.is_some() && rhs_ty.is_some();
        // An absent operand has no value constraint. Recovery types still retain
        // their own expression diagnostics and known counterpart constraints.
        let lhs_ty = lhs_ty.unwrap_or(Ty::unknown());
        let rhs_ty = rhs_ty.unwrap_or(Ty::unknown());
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
                if !self.matching_numeric_operands(&lhs_ty, &rhs_ty) {
                    self.emit_binary_operand_type_mismatch(
                        op,
                        "matching numeric",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    );
                }
                if !produces_operands {
                    Ty::unknown()
                } else if matches!((lhs_ty).kind(), TyKind::Unknown | TyKind::Error)
                    || matches!((rhs_ty).kind(), TyKind::Unknown | TyKind::Error)
                {
                    Ty::error()
                } else {
                    lhs_ty
                }
            }
            BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::Shr => {
                let integer = |ty: &Ty| {
                    ty.is_unresolved()
                        || matches!((ty).kind(), TyKind::Builtin(b) if b.integer_layout().is_some())
                };
                if !integer(&lhs_ty)
                    || !integer(&rhs_ty)
                    || (!matches!(op, BinaryOp::Shl | BinaryOp::Shr)
                        && lhs_ty.conflicts_with(&rhs_ty))
                {
                    self.emit_binary_operand_type_mismatch(
                        op,
                        "integer operands or an applicable operator trait",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    );
                }
                if produces_operands {
                    lhs_ty
                } else {
                    Ty::unknown()
                }
            }
            BinaryOp::IdentityEq | BinaryOp::IdentityNotEq => {
                if [&lhs_ty, &rhs_ty].into_iter().any(|ty| {
                    !matches!(
                        (ty).kind(),
                        TyKind::Unknown
                            | TyKind::Error
                            | TyKind::Struct(_)
                            | TyKind::NativeObject(_)
                            | TyKind::Array(_)
                    )
                }) {
                    self.emit_binary_operand_type_mismatch(
                        op,
                        "statically known object types",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    );
                }
                Ty::builtin(BuiltinType::Bool)
            }
            BinaryOp::Eq | BinaryOp::NotEq => {
                if lhs_ty.conflicts_with(&rhs_ty)
                    || [&lhs_ty, &rhs_ty].into_iter().any(|ty| {
                        !matches!((ty).kind(), TyKind::Unknown | TyKind::Error)
                            && !self
                                .trait_solver
                                .standard(
                                    Protocol::PartialEq,
                                    ty,
                                    &env.generic_bounds,
                                    BODY_SEARCH_LIMITS,
                                )
                                .unwrap_or(false)
                    })
                {
                    self.emit_binary_operand_type_mismatch(
                        op, "matching", &lhs_ty, &rhs_ty, rhs_expr,
                    );
                }
                Ty::builtin(BuiltinType::Bool)
            }
            BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge => {
                let supports_ordering = |ty: &Ty| {
                    matches!((ty).kind(), TyKind::Unknown | TyKind::Error)
                        || self
                            .aggregates
                            .language_trait(Protocol::PartialOrd)
                            .and_then(|requested| self.select_operator(ty, requested, env))
                            .is_some()
                };
                if lhs_ty.conflicts_with(&rhs_ty)
                    || !supports_ordering(&lhs_ty)
                    || !supports_ordering(&rhs_ty)
                {
                    self.emit_binary_operand_type_mismatch(
                        op,
                        "matching PartialOrd",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    );
                }
                Ty::builtin(BuiltinType::Bool)
            }
            BinaryOp::AndAnd | BinaryOp::OrOr => {
                if lhs_ty.conflicts_with(&Ty::builtin(BuiltinType::Bool))
                    || rhs_ty.conflicts_with(&Ty::builtin(BuiltinType::Bool))
                {
                    self.emit_binary_operand_type_mismatch(op, "bool", &lhs_ty, &rhs_ty, rhs_expr);
                }
                Ty::builtin(BuiltinType::Bool)
            }
        }
    }

    pub(super) fn matching_numeric_operands(&self, lhs: &Ty, rhs: &Ty) -> bool {
        if matches!((lhs).kind(), TyKind::Unknown | TyKind::Error)
            || matches!((rhs).kind(), TyKind::Unknown | TyKind::Error)
        {
            return [lhs, rhs].into_iter().all(|ty| {
                matches!((ty).kind(), TyKind::Unknown | TyKind::Error) || surface::is_numeric(ty)
            });
        }
        surface::supports_arithmetic(lhs, rhs)
    }

    pub(super) fn emit_binary_operand_type_mismatch(
        &mut self,
        op: BinaryOp,
        expected: &'static str,
        lhs: &Ty,
        rhs: &Ty,
        span_expr: ExprId,
    ) {
        self.diagnostics.push(
            Diagnostic::error(DiagnosticKind::BinaryOperandTypeMismatch {
                operator: self.binary_operator_name(op),
                expected: expected.to_owned(),
                lhs: self.declarations.display_type(lhs),
                rhs: self.declarations.display_type(rhs),
            })
            .with_span(self.lowered.module.expr_span(span_expr)),
        );
    }

    pub(super) fn binary_operator_name(&self, op: BinaryOp) -> &'static str {
        match op {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::BitAnd => "&",
            BinaryOp::BitOr => "|",
            BinaryOp::BitXor => "^",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",

            BinaryOp::Eq => "==",
            BinaryOp::NotEq => "!=",
            BinaryOp::IdentityEq => "===",
            BinaryOp::IdentityNotEq => "!==",
            BinaryOp::Lt => "<",
            BinaryOp::Gt => ">",
            BinaryOp::Le => "<=",
            BinaryOp::Ge => ">=",
            BinaryOp::AndAnd => "&&",
            BinaryOp::OrOr => "||",
        }
    }

    pub(super) fn check_condition_type(
        &mut self,
        expr_id: ExprId,
        context: &'static str,
        env: &mut BodyTypeEnv,
    ) -> Result<bool, Cancelled> {
        let ty = self.infer_expr_type(expr_id, env);
        let completes = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            expr_id,
            self.cancel,
        )?;
        if completes && ty.conflicts_with(&Ty::builtin(BuiltinType::Bool)) {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::ConditionTypeMismatch {
                    context,
                    found: self.declarations.display_type(&ty),
                })
                .with_span(self.lowered.module.expr_span(expr_id)),
            );
        }
        Ok(completes)
    }
}
