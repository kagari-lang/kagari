//! Body traversal and inference orchestration; specialized operations live in child modules.

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use crate::{
    aggregates::{CatalogView, implementations::search::BoundCheck},
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    semantic::signatures::BodySignatures,
    typeck::{
        BodyTypeEnv, TopLevelTypeIndex, TypeIndexes, applications, completion,
        diagnostics::expr_diagnostic_span,
        inference::InferenceTable,
        queries::BorrowedSema,
        scalar::ScalarValue,
        state::TypeCheckState,
        trait_solver::{BODY_SEARCH_LIMITS, TraitSolver},
        ty::{TypeContext, resolve_type_in},
    },
    typed_imports::functions::ImportedFunctions,
    types::TyExt,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        expr::{ExprKind, literal::LiteralKind},
        ids::{BlockId, ConstId, ExprId},
    },
    lower::LoweredModule,
};
use kagari_types::{
    language::Protocol,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{Ty, TyKind, access::supports_array_repetition},
};

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use smallvec::SmallVec;

mod asynchronous;
mod calls;
mod closures;
mod constructors;
mod direct;
mod methods;
mod patterns;
mod places;
mod statements;
mod trait_calls;

mod iteration;
mod joins;
mod local_functions;
mod numeric;
mod operators;
mod solving;
mod standard;

#[derive(Clone)]
enum LoopResult {
    Statement,
    Expression(Box<LoopValue>),
    /// A break here targets a value loop but cannot contribute a result to it.
    UnreachableExpression,
}

#[derive(Clone)]
struct LoopValue {
    expected: Option<Ty>,
    found: Option<Ty>,
}

struct ClosureReturn {
    ty: Ty,
    span: Span,
    /// Expected type already reported for this explicit return during traversal.
    reported: Option<Ty>,
}

/// Per-function/constant semantic traversal state borrowing prepared catalogs.
///
/// The checker reads lowered nodes and resolved names, updates the body environment,
/// and writes diagnostics plus semantic facts through `TypeCheckState`. `InferenceTable` holds temporary inference
/// variables; solving/recheck state must be sealed before publishing the table.
/// Loop and closure stacks keep expected/result types separate from outer returns.
/// Ordinary node visits share a 64-visit cancellation batch. Long searches and
/// solver traversals retain internal checks; resource limits are never sampled.
/// Once cancellation is observed, `stopped` prevents more inference work. Callers
/// must consume the checker with `finish` before accepting its temporary facts.
pub(crate) struct BodyChecker<'a> {
    aggregates: &'a CatalogView<'a>,
    trait_solver: TraitSolver<'a>,
    imported_functions: &'a ImportedFunctions,
    declarations: &'a Declarations,
    cancel: &'a CancellationToken,
    /// Sticky stop state; recovery placeholders are discarded at the stage exit.
    stopped: bool,
    /// Remaining ordinary node visits before the next shared-token read.
    visits_until_poll: u8,
    lowered: &'a LoweredModule,
    names: &'a ResolvedNames,
    signatures: &'a BodySignatures,
    top_level_index: &'a TopLevelTypeIndex,
    const_values: Option<&'a HashMap<ConstId, ScalarValue>>,
    diagnostics: &'a mut SmallVec<[Diagnostic; 4]>,
    /// Mutable semantic output; node keys belong to `lowered`.
    type_table: &'a mut TypeCheckState,
    function_name: &'a str,
    /// Result contract of the currently checked callable context.
    expected_return: Ty,
    async_body: bool,
    loop_depth: usize,
    /// Nested loop result expectations and observed `break` value types.
    loop_results: Vec<LoopResult>,
    /// Expression-inference recursion depth, limited before nested inference proceeds.
    inference_depth: usize,
    /// Nested closure return observations, separate from the enclosing function.
    closure_returns: Vec<Vec<ClosureReturn>>,
    /// Body-local variables and constraints, never a reusable signature object.
    inference: InferenceTable,
    mode: CheckingMode,
    /// Abandon the private trial, not the source query.
    needs_inference: bool,
    /// Call-site type arguments retained across inference/recheck passes.
    explicit_arguments: HashMap<ExprId, Vec<Ty>>,
    used_explicit_arguments: HashSet<ExprId>,
    /// Deferred propagation output/residual defaults awaiting inference resolution.
    propagation_defaults: Vec<(Ty, Ty)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckingMode {
    LegacyNonInfer,
    Direct,
    Solving,
    Final,
}

impl CheckingMode {
    fn uses_inference(self) -> bool {
        matches!(self, Self::Solving | Self::Final)
    }

    fn is_solving(self) -> bool {
        self == Self::Solving
    }
}

impl<'a> BodyChecker<'a> {
    fn queries(&self) -> BorrowedSema<'a> {
        BorrowedSema {
            aggregates: self.aggregates,
            declarations: self.declarations,
            signatures: self.signatures,
            imported_functions: self.imported_functions,
            imported_constants: &self.top_level_index.imported_constants,
            const_values: self.const_values,
        }
    }

    /// Observes cancellation at a root/algorithm boundary and retains the stop state.
    fn cancelled(&mut self) -> bool {
        self.stopped = self.stopped || self.cancel.check().is_err();
        self.stopped
    }

    fn interrupted(&mut self) -> bool {
        self.cancelled() || self.needs_inference
    }

    fn stop_requested(&self) -> bool {
        self.stopped || self.needs_inference
    }

    fn is_direct(&self) -> bool {
        self.mode == CheckingMode::Direct
    }

    fn require_inference(&mut self) {
        debug_assert!(self.is_direct());
        self.needs_inference = true;
    }

    /// Ordinary node traversals share one progress counter, including recursion.
    /// Long algorithms keep their own internal checks and exact resource budgets.
    fn checkpoint(&mut self) -> bool {
        #[cfg(test)]
        checkpoint(Checkpoint::BodyNodes);
        if self.stop_requested() {
            return false;
        }
        if self.visits_until_poll == 0 {
            self.visits_until_poll = 63;
            !self.interrupted()
        } else {
            self.visits_until_poll -= 1;
            true
        }
    }

    /// Closes the private checker before any of its facts may leave the phase.
    /// Temporary placeholders produced while unwinding cancellation are not recovery facts.
    pub(crate) fn finish(mut self) -> Result<(), Cancelled> {
        if self.cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }

    pub(crate) fn new(
        lowered: &'a LoweredModule,
        names: &'a ResolvedNames,
        indexes: TypeIndexes<'a>,
        diagnostics: &'a mut SmallVec<[Diagnostic; 4]>,
        type_table: &'a mut TypeCheckState,
        function_name: &'a str,
        expected_return: Ty,
    ) -> Self {
        Self {
            imported_functions: indexes.imported_functions,
            aggregates: indexes.aggregates,
            trait_solver: TraitSolver::new(indexes.aggregates, indexes.cancel),
            declarations: indexes.declarations,
            cancel: indexes.cancel,
            stopped: false,
            visits_until_poll: 0,
            lowered,
            names,
            signatures: indexes.signatures,
            top_level_index: indexes.top_level_index,
            const_values: indexes.const_values,
            diagnostics,
            type_table,
            function_name,
            expected_return,
            async_body: false,
            loop_depth: 0,
            loop_results: Vec::new(),
            inference_depth: 0,
            closure_returns: Vec::new(),
            inference: Default::default(),
            mode: CheckingMode::LegacyNonInfer,
            needs_inference: false,
            explicit_arguments: Default::default(),
            used_explicit_arguments: Default::default(),
            propagation_defaults: Vec::new(),
        }
    }

    fn normalize_header(&self, ty: &Ty) -> Ty {
        if !ty.contains_projection() {
            return ty.clone();
        }
        // Declaration recovery has an infallible type surface. Checked trait
        // queries use the fallible root API; finish checks cancellation before
        // these recovery facts can leave the body checker.
        self.trait_solver
            .normalize(ty, BoundCheck::HeaderOnly, None, BODY_SEARCH_LIMITS)
            .unwrap_or_else(|_| Ty::error())
    }

    pub(crate) fn set_async(&mut self, is_async: bool) {
        self.async_body = is_async;
    }

    pub(crate) fn infer_block_types(&mut self, block_id: BlockId, env: &mut BodyTypeEnv) -> Ty {
        self.infer_block_types_expected(block_id, env, None)
    }

    /// Checks statements and the tail under an optional expected type, then accounts for whether the block can complete.
    pub(crate) fn infer_block_types_expected(
        &mut self,
        block_id: BlockId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let block = self.lowered.module.block(block_id);
        for stmt in block.statements() {
            self.check_stmt(stmt, env);
            if self.stop_requested() {
                return Ty::unknown();
            }
        }

        let result = block
            .tail_expr()
            .map_or(Ty::builtin(BuiltinType::Unit), |expr| {
                self.infer_expr_with_coercion(expr, env, expected)
            });
        if completion::block_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            block_id,
            self.cancel,
        )
        .unwrap_or_else(|_| {
            self.stopped = true;
            true
        }) {
            result
        } else {
            Ty::builtin(BuiltinType::Never)
        }
    }

    pub(crate) fn infer_expr_type(&mut self, expr_id: ExprId, env: &mut BodyTypeEnv) -> Ty {
        self.infer_expr_type_expected(expr_id, env, None)
    }

    /// Applies source context and the depth bound, computes an expression type, and records its semantic fact.
    pub(super) fn infer_expr_type_expected(
        &mut self,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        if !self.checkpoint() {
            return Ty::unknown();
        }
        const MAX_INFERENCE_DEPTH: usize = 32;
        if self.inference_depth >= MAX_INFERENCE_DEPTH {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                    resource: "expression inference depth",
                    limit: MAX_INFERENCE_DEPTH,
                })
                .with_span(self.lowered.module.expr_span(expr_id)),
            );
            return Ty::unknown();
        }
        self.inference_depth += 1;
        let expected = self.expression_context(expr_id, expected);
        self.prepare_call_type_arguments(expr_id, env);
        if self.stop_requested() {
            self.inference_depth -= 1;
            return Ty::unknown();
        }
        let result = self.infer_expr_type_expected_inner(expr_id, env, expected.as_ref());
        if self.stop_requested() {
            self.inference_depth -= 1;
            return Ty::unknown();
        }
        self.type_table.insert_expr(expr_id, result.clone());
        let result = if completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            expr_id,
            self.cancel,
        )
        .unwrap_or_else(|_| {
            self.stopped = true;
            true
        }) {
            result
        } else {
            Ty::builtin(BuiltinType::Never)
        };
        let result = self.constrain_expression(expr_id, result, expected.as_ref());
        self.check_call_type_arguments_used(expr_id);
        env.exprs.insert(expr_id, result.clone());
        self.type_table.insert_expr(expr_id, result.clone());
        self.inference_depth -= 1;
        result
    }

    fn infer_expr_type_expected_inner(
        &mut self,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        if let Some(ty) = env.exprs.get(&expr_id).cloned() {
            return ty;
        }

        if let Some(ty) = self.infer_local_function_value(expr_id, env, expected) {
            return ty;
        }
        let expr = self.lowered.module.expr(expr_id);
        if let Some(ty) = self.infer_associated_const(expr_id, env) {
            env.exprs.insert(expr_id, ty.clone());
            self.type_table.insert_expr(expr_id, ty.clone());
            return ty;
        }
        let ty = match &expr.kind {
            ExprKind::Missing => {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::ExpectedExpression)
                        .with_span(expr_diagnostic_span(&self.lowered.module, expr_id)),
                );
                Ty::unknown()
            }
            ExprKind::Name { path }
                if path.explicit_type().is_some() || self.enum_member(expr_id).is_some() =>
            {
                self.infer_enum_constructor(expr_id, expr_id, [].into_iter(), env, expected)
                    .expect("resolved enum member owner")
            }
            ExprKind::Name { path } => self
                .names
                .expr_resolution(expr_id)
                .and_then(|resolved| match resolved {
                    ResolvedName::Param(id) => env.params.get(&id).cloned(),
                    ResolvedName::Local(id) => env.locals.get(&id).cloned(),
                    ResolvedName::Const(id) => self.top_level_index.consts.get(&id).cloned(),
                    ResolvedName::Static(id) => self.signatures.static_type(id).cloned(),
                    ResolvedName::Definition(id) => {
                        if let Some(item) = self.top_level_index.imported_constants.get(&id) {
                            self.type_table.insert_scalar(expr_id, item.value.clone());
                            Some(item.value.ty())
                        } else {
                            self.top_level_index
                                .imported_statics
                                .get(&id)
                                .map(|item| self.normalize_header(&item.ty))
                        }
                    }
                    ResolvedName::Function(_)
                    | ResolvedName::Namespace(_)
                    | ResolvedName::Module(_)
                    | ResolvedName::TypeAlias(_)
                    | ResolvedName::NativeType(_)
                    | ResolvedName::Struct(_)
                    | ResolvedName::Enum(_)
                    | ResolvedName::Trait(_) => None,
                })
                .unwrap_or_else(|| {
                    let name = path.names(&self.lowered.module.nodes).to_string();
                    let mut diagnostic =
                        Diagnostic::error(if self.names.expr_resolution(expr_id).is_some() {
                            DiagnosticKind::InvalidValueTarget { name }
                        } else {
                            DiagnosticKind::UnknownName { name }
                        })
                        .with_span(self.lowered.module.expr_span(expr_id));
                    if let Some(replacement) = self.names.spellings.get(&expr_id) {
                        diagnostic = diagnostic.with_spelling(replacement.clone());
                    }
                    self.diagnostics.push(diagnostic);
                    Ty::error()
                }),
            ExprKind::Literal(literal)
                if matches!(literal.kind, LiteralKind::Number | LiteralKind::Float) =>
            {
                self.infer_numeric_literal(expr_id, literal, expected, false)
            }
            ExprKind::Literal(literal) => match ScalarValue::parse(literal) {
                Ok(value) => {
                    let ty = value.ty();
                    self.type_table.insert_scalar(expr_id, value);
                    ty
                }
                Err(reason) => {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidLiteral {
                            reason: reason.to_string(),
                        })
                        .with_span(self.lowered.module.expr_span(expr_id)),
                    );
                    Ty::error()
                }
            },
            ExprKind::InterpolatedString(parts) => {
                for part in parts.iter() {
                    self.infer_expr_type(part, env);
                }
                Ty::builtin(BuiltinType::String)
            }
            ExprKind::FormatPart { expr, debug } => {
                let ty = self.infer_expr_type(*expr, env);
                let protocol = if *debug {
                    Protocol::Debug
                } else {
                    Protocol::Display
                };
                let completes = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *expr,
                    self.cancel,
                )
                .unwrap_or_else(|_| {
                    self.stopped = true;
                    false
                });
                if completes
                    && self
                        .aggregates
                        .language_trait(protocol)
                        .and_then(|requested| {
                            self.record_operator(expr_id, *expr, &ty, requested, env)
                        })
                        .is_none()
                    && !ty.is_unresolved()
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                            type_name: format!(
                                "interpolation requires {} for {}",
                                protocol.name(),
                                self.declarations.display_type(&ty)
                            ),
                        })
                        .with_span(self.lowered.module.expr_span(*expr)),
                    );
                }
                Ty::builtin(BuiltinType::String)
            }
            ExprKind::Await { expr } => self.infer_await(expr_id, *expr, env, expected),
            ExprKind::Propagate { expr } => self.infer_propagation(expr_id, *expr, env, expected),
            ExprKind::Cast { expr, target } => {
                let input = self.infer_expr_type(*expr, env);
                let context = TypeContext {
                    declarations: self.declarations,
                    generics: &env.generics,
                    self_type: None,
                    implementation: None,
                };
                let output = resolve_type_in(
                    &self.lowered.module,
                    *target,
                    context,
                    self.type_table,
                    self.cancel,
                );
                let completes = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *expr,
                    self.cancel,
                )
                .unwrap_or_else(|_| {
                    self.stopped = true;
                    false
                });
                if completes
                    && !matches!(
                        (input).kind(),
                        TyKind::Infer(_) | TyKind::Unknown | TyKind::Error
                    )
                    && !matches!(((input).kind(), (output).kind()), (TyKind::Builtin(a), TyKind::Builtin(b)) if a.can_cast_to(*b))
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidNumericCast {
                            from: self.declarations.display_type(&input),
                            to: self.declarations.display_type(&output),
                        })
                        .with_span(self.lowered.module.expr_span(expr_id)),
                    );
                }
                output
            }
            ExprKind::Prefix { op, expr } => {
                self.infer_prefix_operator(expr_id, op, expr, env, expected)
            }
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                let kind = RangeKind::from_parts(start.is_some(), end.is_some(), *inclusive)
                    .unwrap_or(RangeKind::Full);
                let mut element = match (expected).map(Ty::kind) {
                    Some(TyKind::Range(item, _)) => Some((**item).clone()),
                    _ => None,
                };
                for operand in start.iter().chain(end) {
                    let actual = self.infer_expr_with_coercion(*operand, env, element.as_ref());
                    if let Some(expected) = &mut element {
                        if expected.conflicts_with(&actual) {
                            self.diagnostics.push(
                                Diagnostic::error(DiagnosticKind::UnaryOperandTypeMismatch {
                                    operator: "range",
                                    expected: self.declarations.display_type(expected),
                                    found: self.declarations.display_type(&actual),
                                })
                                .with_span(self.lowered.module.expr_span(*operand)),
                            );
                        }
                        expected.recover_from(&actual);
                    } else {
                        element = Some(actual);
                    }
                }
                Ty::range(
                    Box::new(element.unwrap_or(Ty::builtin(BuiltinType::Unit))),
                    kind,
                )
            }
            ExprKind::Binary { lhs, op, rhs } => {
                self.infer_binary_operator(expr_id, lhs, op, rhs, env, expected)
            }
            ExprKind::Call { callee, args, .. } => {
                if matches!(
                    self.lowered.module.expr(*callee).kind,
                    ExprKind::Name { .. }
                ) && let Some(ty) =
                    self.infer_trait_method_call_type(expr_id, *callee, *args, env, expected)
                {
                    ty
                } else if let Some(ty) =
                    self.infer_enum_constructor(expr_id, *callee, args.iter(), env, expected)
                {
                    ty
                } else if let Some(method_ty) =
                    self.infer_inherent_method_call_type(expr_id, *callee, *args, env, expected)
                {
                    method_ty
                } else if let Some(method_ty) =
                    self.infer_trait_method_call_type(expr_id, *callee, *args, env, expected)
                {
                    method_ty
                } else {
                    self.infer_function_call_type(expr_id, *callee, *args, env, expected)
                }
            }
            ExprKind::Closure { .. } | ExprKind::AsyncBlock { .. } => {
                self.infer_closure(expr_id, env, expected)
            }
            ExprKind::Field { receiver, name } => {
                let receiver_ty = self.infer_expr_type(*receiver, env);
                let Ok(completes) = completion::expr_can_complete(
                    &self.lowered.module,
                    self.names,
                    self.type_table,
                    *receiver,
                    self.cancel,
                ) else {
                    return Ty::unknown();
                };
                if name.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::ExpectedFieldName)
                            .with_span(self.lowered.module.expr_span(expr_id)),
                    );
                    Ty::error()
                } else if !completes {
                    Ty::unknown()
                } else {
                    self.checked_member_type(&receiver_ty, name, expr_id)
                }
            }
            ExprKind::Index { receiver, index } => {
                self.infer_index_operator(expr_id, receiver, index, env)
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => self.infer_if_type(condition, *then_branch, *else_branch, env, expected),
            ExprKind::Match { scrutinee, arms } => {
                self.infer_match_type(expr_id, *scrutinee, *arms, env, expected)
            }
            ExprKind::StructInit {
                path, fields, base, ..
            } => {
                if self.enum_member(expr_id).is_some() {
                    let args = fields.iter().map(|field| field.value);
                    let result = self
                        .infer_enum_constructor(expr_id, expr_id, args, env, expected)
                        .unwrap_or(Ty::error());
                    if let Some(base) = base {
                        self.infer_expr_type(*base, env);
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::InvalidStructInitializer {
                                struct_name: path.names(&self.lowered.module.nodes).to_string(),
                                reason: "enum variants do not support struct update".into(),
                            })
                            .with_span(self.lowered.module.expr_span(expr_id)),
                        );
                    }
                    result
                } else {
                    self.infer_struct_init_type(*path, *fields, *base, expr_id, env, expected)
                }
            }
            ExprKind::Tuple(elements) => {
                if elements.is_empty() {
                    Ty::builtin(BuiltinType::Unit)
                } else {
                    let mut types = Vec::with_capacity(elements.len());
                    for (index, expr) in elements.iter().enumerate() {
                        if self.interrupted() {
                            return Ty::unknown();
                        }
                        let member = match (expected).map(Ty::kind) {
                            Some(TyKind::Tuple(types)) if types.len() == elements.len() => {
                                types.get(index)
                            }
                            _ => None,
                        };
                        types.push(self.infer_expr_with_coercion(expr, env, member));
                    }
                    Ty::tuple(types)
                }
            }
            ExprKind::ArrayRepeat { value, count } => {
                let member = expected.and_then(Ty::array_element);
                let element = self.infer_expr_with_coercion(*value, env, member);
                let cancel = self.cancel;
                if !self.mode.is_solving()
                    && !supports_array_repetition(
                        &element,
                        |instance| {
                            if self.interrupted() {
                                return None;
                            }
                            let contract = self.aggregates.enumeration(&instance.declaration)?;
                            let substitution = contract
                                .generic_params
                                .iter()
                                .cloned()
                                .zip(instance.arguments.iter().cloned())
                                .collect();
                            Some(
                                contract
                                    .variants
                                    .iter()
                                    .flat_map(|v| &v.payload)
                                    .map(|ty| ty.substitute(&substitution))
                                    .collect(),
                            )
                        },
                        cancel,
                    )
                {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::StandardConstraintNotSatisfied {
                            type_name: self.declarations.display_type(&element),
                            constraint: "array repetition without shared mutable objects".into(),
                            reason: "initialize each element separately to create distinct objects"
                                .into(),
                        })
                        .with_span(self.lowered.module.expr_span(*value)),
                    );
                }
                let length_type = Ty::builtin(BuiltinType::U64);
                let actual = self.infer_expr_with_coercion(*count, env, Some(&length_type));
                if actual.conflicts_with(&length_type) {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::UnaryOperandTypeMismatch {
                            operator: "array repeat count",
                            expected: self.declarations.display_type(&length_type),
                            found: self.declarations.display_type(&actual),
                        })
                        .with_span(self.lowered.module.expr_span(*count)),
                    );
                }
                Ty::array(Box::new(element))
            }
            ExprKind::Array {
                elements,
                element_type,
            } => {
                let intrinsic = element_type.map(Ty::builtin);
                let member = intrinsic
                    .as_ref()
                    .or_else(|| expected.and_then(Ty::array_element));
                let mut element_ty = intrinsic.clone();
                let mut reachable = true;
                for expr in elements.iter() {
                    if self.interrupted() {
                        return Ty::unknown();
                    }
                    let ty =
                        self.infer_expr_with_coercion(expr, env, member.or(element_ty.as_ref()));
                    if !reachable {
                        continue;
                    }
                    let Ok(completes) = completion::expr_can_complete(
                        &self.lowered.module,
                        self.names,
                        self.type_table,
                        expr,
                        self.cancel,
                    ) else {
                        return Ty::unknown();
                    };
                    if !completes {
                        reachable = false;
                        continue;
                    }
                    if let Some(element_ty) = &mut element_ty {
                        if ty.conflicts_with(element_ty) {
                            self.diagnostics.push(
                                Diagnostic::error(DiagnosticKind::ArrayElementTypeMismatch {
                                    expected: self.declarations.display_type(element_ty),
                                    found: self.declarations.display_type(&ty),
                                })
                                .with_span(self.lowered.module.expr_span(expr)),
                            );
                        }
                        element_ty.recover_from(&ty);
                    } else {
                        element_ty = Some(ty);
                    }
                }
                Ty::array(Box::new(element_ty.unwrap_or_else(|| {
                    member
                        .filter(|ty| !matches!((ty).kind(), TyKind::Unknown))
                        .cloned()
                        .unwrap_or_else(|| self.inference_variable(expr_id, 1))
                })))
            }
            ExprKind::Loop { body } => {
                self.loop_depth += 1;
                self.loop_results
                    .push(LoopResult::Expression(Box::new(LoopValue {
                        expected: expected.cloned(),
                        found: None,
                    })));
                let _ = self.infer_block_types(*body, env);
                self.loop_depth -= 1;
                match self.loop_results.pop() {
                    Some(LoopResult::Expression(value)) => {
                        value.found.unwrap_or(Ty::builtin(BuiltinType::Never))
                    }
                    _ => Ty::unknown(),
                }
            }
            ExprKind::Block(block) => self.infer_block_types_expected(*block, env, expected),
        };

        applications::validate(
            applications::ApplicationContext {
                declarations: Some(self.declarations),
                catalog: self.aggregates,
                receiver: None,
            },
            &ty,
            &env.generic_bounds,
            self.lowered.module.expr_span(expr_id),
            self.diagnostics,
            self.cancel,
        );
        env.exprs.insert(expr_id, ty.clone());
        self.type_table.insert_expr(expr_id, ty.clone());
        ty
    }
}
