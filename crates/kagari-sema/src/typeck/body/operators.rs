//! Type arithmetic, comparison, indexing and condition operations.
//! Intrinsic scalar rules and declared operator protocols feed checked type/call facts;
//! invalid operands produce diagnostics without inventing executable operations.

use crate::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchLimits, search::ProofOutcome},
    },
    builtin::surface,
    language::{semantics as traits, semantics::callable_signature},
    semantic::body::ModuleFacts,
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, Operand},
        queries::SemaQueries,
        table::CallTarget,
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
    ids::{ExprId, HirOwner},
    nodes::HirNodes,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

fn arithmetic_protocol(op: BinaryOp) -> Option<Protocol> {
    match op {
        BinaryOp::Add => Some(Protocol::Add),
        BinaryOp::Sub => Some(Protocol::Sub),
        BinaryOp::Mul => Some(Protocol::Mul),
        BinaryOp::Div => Some(Protocol::Div),
        BinaryOp::Rem => Some(Protocol::Rem),
        _ => None,
    }
}

pub(super) fn binary_protocol(op: BinaryOp) -> Option<Protocol> {
    match op {
        BinaryOp::BitAnd => Some(Protocol::BitAnd),
        BinaryOp::BitOr => Some(Protocol::BitOr),
        BinaryOp::BitXor => Some(Protocol::BitXor),
        BinaryOp::Shl => Some(Protocol::Shl),
        BinaryOp::Shr => Some(Protocol::Shr),
        _ => arithmetic_protocol(op),
    }
}

impl ModuleFacts {
    /// Identify direct numeric arithmetic in a valid body using its own nodes and catalog.
    /// Without the language trait in scope, operator checking must use the
    /// scalar rule. Require that rule's concrete operands and result as well:
    /// a missing call alone also occurs for recovery, equality and diverging inputs.
    pub fn direct_arithmetic(
        &self,
        nodes: &HirNodes,
        catalog: &CatalogView<'_>,
        id: ExprId,
    ) -> Option<(Protocol, BuiltinType)> {
        let HirOwner::Body(owner) = id.owner() else {
            return None;
        };
        let table = self.type_table();
        let uncoerced = |expr| {
            (table.interface_coercion(expr).is_none() && table.callable_coercion(expr).is_none())
                .then(|| table.expr_type_ref(expr))
                .flatten()
        };
        let result = uncoerced(id)?;
        let TyKind::Builtin(scalar) = result.kind() else {
            return None;
        };
        let operation = match nodes.try_expr(id)?.kind {
            ExprKind::Binary { lhs, op, rhs }
                if uncoerced(lhs)? == result
                    && surface::supports_arithmetic(result, uncoerced(rhs)?) =>
            {
                arithmetic_protocol(op)?
            }
            // A negated numeric literal is checked as one signed scalar, not
            // an operation consuming a separately representable positive value.
            ExprKind::Prefix {
                op: PrefixOp::Neg,
                expr,
            } if !matches!(nodes.try_expr(expr)?.kind, ExprKind::Literal(_))
                && uncoerced(expr)? == result
                && surface::supports_unary_negation(result) =>
            {
                Protocol::Neg
            }
            _ => return None,
        };
        (self.body_is_valid(owner)
            && catalog.protocol(operation).is_none()
            && table.call_resolution(id).is_none())
        .then_some((operation, *scalar))
    }
}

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
        let completes = self.operand_completes(*expr, &inner);
        if completes {
            let protocol = match op {
                PrefixOp::Neg => Protocol::Neg,
                PrefixOp::Not => Protocol::Not,
            };
            if let Some(requested) = self.aggregates.language_trait(protocol)
                && let Some(result) = self.record_operator(expr_id, *expr, &inner, requested)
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
                if completes && self.conflicts(&inner, &Ty::builtin(BuiltinType::Bool)) {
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
        lhs: Operand,
        op: BinaryOp,
        rhs: ExprId,
        env: &mut BodyTypeEnv,
    ) -> (Ty, bool) {
        let arithmetic = binary_protocol(op);
        let lhs_ty = lhs.normal.then_some(lhs.ty);
        let rhs_context = if let Some(protocol) = arithmetic {
            lhs_ty.as_ref().and_then(|left| {
                if matches!(op, BinaryOp::Shl | BinaryOp::Shr)
                    && matches!((left).kind(), TyKind::Builtin(_) | TyKind::Infer(_))
                {
                    return None;
                }
                let mut inputs = self
                    .aggregates
                    .protocol(protocol)
                    .into_iter()
                    .flat_map(|id| self.trait_bounds_for(left, Some(id)))
                    .filter_map(|bound| bound.arguments.into_iter().next());
                let Some(first) = inputs.next() else {
                    return matches!(left.kind(), TyKind::Infer(_) | TyKind::Builtin(_))
                        .then(|| left.clone());
                };
                inputs.all(|input| input == first).then_some(first)
            })
        } else {
            match op {
                BinaryOp::AndAnd | BinaryOp::OrOr => Some(Ty::builtin(BuiltinType::Bool)),
                _ => lhs_ty.clone(),
            }
        };
        let rhs_ty = self.infer_expr_type_expected(rhs, env, rhs_context.as_ref());
        let rhs_completes = self.operand_completes(rhs, &rhs_ty);
        let normal =
            lhs.normal && (rhs_completes || matches!(op, BinaryOp::AndAnd | BinaryOp::OrOr));
        if let (Some(protocol), Some(left)) = (arithmetic, lhs_ty.as_ref())
            && rhs_completes
            && let Some(mut requested) = self.aggregates.language_trait(protocol)
        {
            requested.arguments.push(rhs_ty.clone());
            if let Some(result) = self.record_operator(expr_id, lhs.id, left, requested) {
                return (result, normal);
            }
        }
        if matches!(
            op,
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
        ) && let Some(left) = lhs_ty.as_ref()
            && !matches!((left).kind(), TyKind::Unknown | TyKind::Error)
            && rhs_completes
            && !self.conflicts(left, &rhs_ty)
            && let Some(requested) = self.aggregates.language_trait(Protocol::PartialOrd)
            && self
                .record_operator(expr_id, lhs.id, left, requested)
                .is_some()
        {
            (Ty::builtin(BuiltinType::Bool), normal)
        } else {
            (
                self.infer_binary_type(op, rhs, lhs_ty, rhs_completes.then_some(rhs_ty)),
                normal,
            )
        }
    }

    pub(super) fn infer_index_operator(
        &mut self,
        expr_id: ExprId,
        receiver: Operand,
        index: ExprId,
        env: &mut BodyTypeEnv,
    ) -> Ty {
        let receiver_ty = receiver.ty;
        let (index_ty, _) = self.infer_subscript(&receiver_ty, index, env);
        if receiver.normal {
            // A u64 subscript reads the same fixed storage that
            // assignment writes. Keep protocol selection for other key types
            // and for elements that may be Never. Those have no result slot
            // and must still evaluate the index and trap on an empty array.
            if let TyKind::Array(element) = receiver_ty.kind()
                && index_ty == Ty::builtin(BuiltinType::U64)
                && element.is_concrete()
                && !element.is_never()
            {
                return (**element).clone();
            }
            if let Some(mut requested) = self.aggregates.language_trait(Protocol::Index) {
                requested.arguments.push(index_ty.clone());
                if let Some(result) =
                    self.record_operator(expr_id, receiver.id, &receiver_ty, requested)
                {
                    return result;
                }
            }
            self.checked_index_type(index, &receiver_ty, &index_ty, expr_id)
                .unwrap_or(Ty::error())
        } else {
            Ty::unknown()
        }
    }

    pub(super) fn unique_index_key(&self, receiver: &Ty) -> Option<Ty> {
        if matches!(receiver.kind(), TyKind::Array(_)) {
            return Some(Ty::builtin(BuiltinType::U64));
        }
        let mut keys = self
            .trait_bounds_for(receiver, Some(self.aggregates.protocol(Protocol::Index)?))
            .into_iter()
            .filter_map(|bound| bound.arguments.into_iter().next());
        let key = keys.next()?;
        keys.all(|other| other == key).then_some(key)
    }

    /// Return the key for selection and, during solving only, a provisional
    /// RHS context from the same read contract. A setter cannot select a key.
    pub(super) fn infer_subscript(
        &mut self,
        receiver: &Ty,
        index: ExprId,
        env: &mut BodyTypeEnv,
    ) -> (Ty, Option<Ty>) {
        let array = matches!(receiver.kind(), TyKind::Array(_));
        // A partially known receiver can hide more specific impls. Only a
        // unique matching header may supply context before it resolves.
        let (context, output) = if !array && self.mode.is_solving() && receiver.has_infer() {
            self.inference.pending_receiver(receiver);
            self.aggregates
                .index_for_inference(
                    receiver,
                    self.scope.assumptions(),
                    ImplementationSearchLimits::PROOF,
                    self.cancel,
                )
                .unzip()
        } else {
            (self.unique_index_key(receiver), None)
        };
        // Array positions default to u64, but an expression like id(custom_key)
        // must be able to determine its own type before applying that default.
        let expected = context.as_ref().filter(|_| {
            !array || matches!(self.lowered.module.expr(index).kind, ExprKind::Literal(_))
        });
        let key = self.infer_expr_type_expected(index, env, expected);
        if array && matches!(key.kind(), TyKind::Infer(_)) {
            self.constrain_types(&key, &Ty::builtin(BuiltinType::U64));
            return (self.semantic_type(&key), None);
        }
        // For a non-completing operand, select the unique contract without
        // changing the expression's Never fact. No key or call is emitted.
        if key.is_never() && !array {
            return (context.unwrap_or(key), output);
        }
        (key, output)
    }
}

impl<'a> BodyChecker<'a> {
    pub(super) fn callable_contract(&self, ty: &Ty) -> Option<(NominalTy, Ty)> {
        let callable = self.aggregates.language_trait(Protocol::Fn)?;
        let mut candidates = self
            .trait_bounds_for(ty, Some(&callable.declaration))
            .into_iter()
            .filter_map(|interface| {
                let (mut interface, output) = self.select_operator(ty, interface)?;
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

    pub(super) fn select_protocol(&self, ty: &Ty, requested: NominalTy) -> Option<NominalTy> {
        traits::select_intrinsic_application(
            &requested,
            ty,
            self.aggregates,
            self.scope.assumptions(),
            self.cancel,
        )
        .or_else(|| {
            self.cancel.check().ok()?;
            let mut candidates = self
                .trait_bounds_for(ty, Some(&requested.declaration))
                .into_iter()
                .filter(|bound| bound.arguments == requested.arguments);
            let selected = candidates.next()?;
            (candidates.next().is_none() && selected.satisfies(&requested)).then_some(selected)
        })
    }

    pub(super) fn select_operator(&self, ty: &Ty, requested: NominalTy) -> Option<(NominalTy, Ty)> {
        let interface = self.select_protocol(ty, requested)?;
        let contract = self.queries().trait_signature(&interface.declaration)?;
        let method = contract.methods.first()?;
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        substitution.insert_receiver(contract.id.clone(), ty.clone());
        let result = self.semantic_type(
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
    ) -> Option<Ty> {
        let (interface, result) = self.select_operator(ty, requested)?;
        self.record_selection(site, receiver, ty, interface, result)
    }

    /// A callable signature already carries its selected output. Re-selecting
    /// that enriched view would require a symbolic output to prove itself.
    pub(super) fn record_selection(
        &mut self,
        site: ExprId,
        receiver: ExprId,
        ty: &Ty,
        interface: NominalTy,
        result: Ty,
    ) -> Option<Ty> {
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
    ) -> Ty {
        let produces_operands = lhs_ty.is_some() && rhs_ty.is_some();
        // An absent operand has no value constraint. Recovery types still retain
        // their own expression diagnostics and known counterpart constraints.
        let lhs_ty = lhs_ty.unwrap_or(Ty::unknown());
        let rhs_ty = rhs_ty.unwrap_or(Ty::unknown());
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
                if !self.matching_numeric_operands(&lhs_ty, &rhs_ty) {
                    self.diagnostics.push(self.binary_operand_type_mismatch(
                        op,
                        "matching numeric",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    ));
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
                        && self.conflicts(&lhs_ty, &rhs_ty))
                {
                    self.diagnostics.push(self.binary_operand_type_mismatch(
                        op,
                        "integer operands or an applicable operator trait",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    ));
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
                    self.diagnostics.push(self.binary_operand_type_mismatch(
                        op,
                        "statically known object types",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    ));
                }
                Ty::builtin(BuiltinType::Bool)
            }
            BinaryOp::Eq | BinaryOp::NotEq => {
                let failure = if self.conflicts(&lhs_ty, &rhs_ty) {
                    Some(ProofOutcome::Unsatisfied)
                } else {
                    [&lhs_ty, &rhs_ty]
                        .into_iter()
                        .filter(|ty| !matches!(ty.kind(), TyKind::Unknown | TyKind::Error))
                        .map(|ty| {
                            self.trait_solver
                                .standard(
                                    Protocol::PartialEq,
                                    ty,
                                    &self.scope,
                                    ImplementationSearchLimits::PROOF,
                                )
                                .unwrap_or(ProofOutcome::Unsatisfied)
                        })
                        .find(|outcome| *outcome != ProofOutcome::Proven)
                };
                if let Some(outcome) = failure {
                    let expected = if matches!(outcome, ProofOutcome::MissingMember(_)) {
                        "matching PartialEq"
                    } else {
                        "matching"
                    };
                    let mut diagnostic =
                        self.binary_operand_type_mismatch(op, expected, &lhs_ty, &rhs_ty, rhs_expr);
                    if let ProofOutcome::MissingMember(member) = outcome {
                        diagnostic = diagnostic.with_member(member);
                    }
                    self.diagnostics.push(diagnostic);
                }
                Ty::builtin(BuiltinType::Bool)
            }
            BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge => {
                let supports_ordering = |ty: &Ty| {
                    matches!((ty).kind(), TyKind::Unknown | TyKind::Error)
                        || self
                            .aggregates
                            .language_trait(Protocol::PartialOrd)
                            .and_then(|requested| self.select_operator(ty, requested))
                            .is_some()
                };
                if self.conflicts(&lhs_ty, &rhs_ty)
                    || !supports_ordering(&lhs_ty)
                    || !supports_ordering(&rhs_ty)
                {
                    self.diagnostics.push(self.binary_operand_type_mismatch(
                        op,
                        "matching PartialOrd",
                        &lhs_ty,
                        &rhs_ty,
                        rhs_expr,
                    ));
                }
                Ty::builtin(BuiltinType::Bool)
            }
            BinaryOp::AndAnd | BinaryOp::OrOr => {
                if self.conflicts(&lhs_ty, &Ty::builtin(BuiltinType::Bool))
                    || self.conflicts(&rhs_ty, &Ty::builtin(BuiltinType::Bool))
                {
                    self.diagnostics.push(
                        self.binary_operand_type_mismatch(op, "bool", &lhs_ty, &rhs_ty, rhs_expr),
                    );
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

    fn binary_operand_type_mismatch(
        &self,
        op: BinaryOp,
        expected: &'static str,
        lhs: &Ty,
        rhs: &Ty,
        span_expr: ExprId,
    ) -> Diagnostic {
        Diagnostic::error(DiagnosticKind::BinaryOperandTypeMismatch {
            operator: self.binary_operator_name(op),
            expected: expected.to_owned(),
            lhs: self.declarations.display_type(lhs),
            rhs: self.declarations.display_type(rhs),
        })
        .with_span(self.lowered.module.expr_span(span_expr))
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
        self.cancel.check()?;
        let completes = self.operand_completes(expr_id, &ty);
        if completes && self.conflicts(&ty, &Ty::builtin(BuiltinType::Bool)) {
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
