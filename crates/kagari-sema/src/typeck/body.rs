//! Body traversal and inference orchestration; specialized operations live in child modules.

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use crate::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchError, ImplementationSearchLimits},
    },
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    typeck::{
        BodyTypeEnv, TypeIndexes, completion,
        diagnostics::expr_diagnostic_span,
        inference::InferenceTable,
        queries::{BorrowedSema, Recorder},
        scalar::ScalarValue,
        state::TypeCheckState,
        trait_solver::{BoundScope, TraitSolver},
        ty::{TypeContext, check_script_storage},
    },
    types::TyExt,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        expr::{ExprKind, ExprList, literal::LiteralKind, ops::BinaryOp},
        ids::{BlockId, ExprId},
    },
    lower::LoweredModule,
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use smallvec::SmallVec;
use std::cell::Cell;

use self::{joins::IfJoin, operators::binary_protocol, trait_calls::TraitCallSite};

mod asynchronous;
mod bounds;
mod calls;
mod closures;
mod collections;
mod constructors;
mod control;
mod direct;
mod methods;
mod patterns;
mod places;
mod ranges;
mod statements;
mod trait_calls;

mod function_values;
mod iteration;
mod joins;
mod numeric;
mod operators;
mod relations;
mod solving;
mod standard;

struct Expression {
    id: ExprId,
    expected: Option<Ty>,
}

impl Expression {
    fn uncontextualized(id: ExprId) -> Self {
        Self { id, expected: None }
    }
}

/// The source's normal exit is independent of the type borrowed by a coercion.
struct Operand {
    id: ExprId,
    ty: Ty,
    normal: bool,
}

enum Step<'a> {
    Done(Value),
    Descend(Expression, Continuation<'a>),
}

enum Value {
    /// Reused expression or independently checked declaration reference.
    Checked(Ty),
    /// Non-spine expression; use the general control-flow walk.
    Walk(Ty),
    /// A resumed operation has already combined its required operands.
    Composed(Ty, bool),
}

enum Continuation<'a> {
    Binary(BinaryOp, ExprId),
    Field(&'a str),
    Index(ExprId),
    Call(ExprList<'a>),
    Method {
        callee: ExprId,
        name: &'a str,
        args: ExprList<'a>,
    },
    Else(IfJoin),
}

enum LoopResult {
    UnitOnly,
    Expression(Box<LoopValue>),
}

struct LoopValue {
    expected: Option<Ty>,
    breaks: Vec<(ExprId, Ty)>,
}

struct ClosureReturn {
    ty: Ty,
    span: Span,
    /// Expected type already reported for this explicit return during traversal.
    reported: Option<Ty>,
}

/// Lexical locals can change while these declaration-owned inputs stay fixed.
/// Direct checking, inference and nested closures use the same proof scope.
pub(super) struct BodyContract<'a> {
    pub(super) name: &'a str,
    pub(super) result: Ty,
    pub(super) context: TypeContext<'a>,
    pub(super) scope: BoundScope,
    pub(super) span: Span,
}

impl<'a> BodyContract<'a> {
    pub(super) fn initializer(
        declarations: &'a Declarations,
        name: &'a str,
        result: Ty,
        span: Span,
    ) -> Self {
        Self {
            name,
            result,
            span,
            context: TypeContext {
                declarations,
                generics: &[],
                self_type: None,
                implementation: None,
            },
            scope: BoundScope::default(),
        }
    }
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
    context: TypeContext<'a>,
    scope: BoundScope,
    body_span: Span,
    query_error: Cell<Option<ImplementationSearchError>>,
    trait_solver: TraitSolver<'a>,
    queries: BorrowedSema<'a>,
    declarations: &'a Declarations,
    cancel: &'a CancellationToken,
    /// Sticky stop state; recovery placeholders are discarded at the stage exit.
    stopped: bool,
    /// Remaining ordinary node visits before the next shared-token read.
    visits_until_poll: u8,
    lowered: &'a LoweredModule,
    names: &'a ResolvedNames,
    diagnostics: &'a mut SmallVec<[Diagnostic; 4]>,
    bound_reports: bounds::BoundReports,
    /// Mutable semantic output; node keys belong to `lowered`.
    type_table: &'a mut TypeCheckState,
    function_name: &'a str,
    /// Result contract of the currently checked callable context.
    expected_return: Ty,
    async_body: bool,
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
    /// Expanded binding annotations before any initializer member solves a shared hole.
    binding_targets: HashMap<ExprId, Ty>,
    /// Partially supplied constructor targets before field inference fills their holes.
    struct_targets: HashMap<ExprId, Ty>,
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
        self.queries
    }

    pub(crate) fn record_reads(&mut self, recorder: Option<&'a Recorder<'a>>) {
        self.queries.recorder = recorder;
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
            return Err(Cancelled);
        }
        match self.query_error.get() {
            Some(ImplementationSearchError::Cancelled) => return Err(Cancelled),
            Some(ImplementationSearchError::LimitExceeded) => self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                    resource: "trait implementation search",
                    limit: ImplementationSearchLimits::PROOF.max_checks,
                })
                .with_span(self.body_span),
            ),
            None => {}
        }
        Ok(())
    }

    pub(crate) fn new(
        lowered: &'a LoweredModule,
        names: &'a ResolvedNames,
        indexes: TypeIndexes<'a>,
        diagnostics: &'a mut SmallVec<[Diagnostic; 4]>,
        type_table: &'a mut TypeCheckState,
        contract: BodyContract<'a>,
    ) -> Self {
        Self {
            queries: BorrowedSema {
                inputs: indexes,
                recorder: None,
            },
            aggregates: indexes.aggregates,
            trait_solver: TraitSolver::new(indexes.aggregates, indexes.cancel),
            declarations: indexes.declarations,
            cancel: indexes.cancel,
            stopped: false,
            visits_until_poll: 0,
            lowered,
            names,
            diagnostics,
            type_table,
            function_name: contract.name,
            expected_return: contract.result,
            scope: contract.scope,
            context: contract.context,
            body_span: contract.span,
            query_error: Cell::new(None),
            async_body: false,
            loop_results: Vec::new(),
            inference_depth: 0,
            closure_returns: Vec::new(),
            inference: Default::default(),
            bound_reports: Default::default(),
            mode: CheckingMode::LegacyNonInfer,
            needs_inference: false,
            explicit_arguments: Default::default(),
            used_explicit_arguments: Default::default(),
            binding_targets: Default::default(),
            struct_targets: Default::default(),
            propagation_defaults: Vec::new(),
        }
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
        let result = self.infer_block_contents(block_id, env, expected);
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

    fn infer_block_contents(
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

        block
            .tail_expr()
            .map_or(Ty::builtin(BuiltinType::Unit), |expr| {
                self.infer_expr_with_coercion(expr, env, expected)
            })
    }

    pub(crate) fn infer_expr_type(&mut self, expr_id: ExprId, env: &mut BodyTypeEnv) -> Ty {
        self.infer_expr_type_expected(expr_id, env, None)
    }

    /// Normalizes a non-completing expression to Never before constraints.
    /// A caller deciding whether that operand produced a value can consume
    /// the result directly. Loop exits still require the full control walk.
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
        let result = self.infer_chain(
            Expression {
                id: expr_id,
                expected: expected.cloned(),
            },
            env,
        );
        self.inference_depth -= 1;
        result
    }

    /// Only spine edges share a depth entry. RHSs, arguments, keys, conditions
    /// and branch bodies re-enter through the ordinary bounded entry point.
    fn infer_chain(&mut self, mut expr: Expression, env: &mut BodyTypeEnv) -> Ty {
        let mut pending = Vec::new();
        let mut operand = loop {
            self.enter_expr(&mut expr, env);
            if self.stop_requested() {
                return Ty::unknown();
            }
            if let Some(ty) = env.exprs.get(&expr.id).cloned() {
                break self.finish_expr(expr, Value::Checked(ty), env);
            }
            match self.step_expr(&expr, env) {
                Step::Done(value) => break self.finish_expr(expr, value, env),
                Step::Descend(child, continuation) => {
                    if !self.checkpoint() {
                        return Ty::unknown();
                    }
                    pending.push((expr, continuation));
                    expr = child;
                }
            }
        };
        while let Some((parent, continuation)) = pending.pop() {
            if !self.checkpoint() {
                return Ty::unknown();
            }
            let (ty, normal) = self.resume_expr(&parent, continuation, operand, env);
            operand = self.finish_expr(parent, Value::Composed(ty, normal), env);
        }
        operand.ty
    }

    fn enter_expr(&mut self, expr: &mut Expression, env: &BodyTypeEnv) {
        expr.expected = self
            .expression_context(expr.id, expr.expected.as_ref())
            .map(|ty| self.semantic_type(&ty));
        self.prepare_call_type_arguments(expr.id, env);
    }

    fn resume_expr(
        &mut self,
        parent: &Expression,
        continuation: Continuation<'_>,
        operand: Operand,
        env: &mut BodyTypeEnv,
    ) -> (Ty, bool) {
        let id = parent.id;
        let normal = operand.normal;
        match continuation {
            Continuation::Binary(op, rhs) => self.infer_binary_operator(id, operand, op, rhs, env),
            Continuation::Field(name) => (self.field_type(id, name, &operand), normal),
            Continuation::Index(index) => {
                let ty = self.infer_index_operator(id, operand, index, env);
                (ty, normal && self.checked_operand_normal(index))
            }
            Continuation::Call(args) => {
                let ty = self.infer_value_call(id, operand, args, env);
                (
                    ty,
                    normal && args.iter().all(|arg| self.checked_operand_normal(arg)),
                )
            }
            Continuation::Method { callee, name, args } => {
                let expected = parent.expected.as_ref();
                let (ty, callee_normal) = if let Some(ty) = self.infer_inherent_method_call_type(
                    id,
                    callee,
                    operand.ty.clone(),
                    args,
                    env,
                    expected,
                ) {
                    (ty, normal)
                } else if let Some(ty) = self.infer_trait_method_call_type(
                    id,
                    callee,
                    TraitCallSite {
                        receiver: Some(operand.id),
                        receiver_type: operand.ty.clone(),
                        name: name.to_owned(),
                        interface: None,
                    },
                    args,
                    env,
                    expected,
                ) {
                    (ty, normal)
                } else {
                    // A callable field is a value only after both method lookups
                    // decline it. Reuse the receiver instead of entering it again.
                    let mut field = Expression::uncontextualized(callee);
                    self.enter_expr(&mut field, env);
                    let ty = self.field_type(callee, name, &operand);
                    let field = self.finish_expr(field, Value::Composed(ty, normal), env);
                    let field_normal = field.normal;
                    (self.infer_value_call(id, field, args, env), field_normal)
                };
                (
                    ty,
                    callee_normal && args.iter().all(|arg| self.checked_operand_normal(arg)),
                )
            }
            Continuation::Else(join) => self.finish_if(join, operand, env),
        }
    }

    fn field_type(&mut self, id: ExprId, name: &str, receiver: &Operand) -> Ty {
        if name.is_empty() {
            // The parser already diagnosed the missing name after the dot.
            Ty::error()
        } else if !receiver.normal {
            Ty::unknown()
        } else {
            self.checked_member_type(&receiver.ty, name, id)
        }
    }

    fn finish_expr(
        &mut self,
        expr: Expression,
        mut value: Value,
        env: &mut BodyTypeEnv,
    ) -> Operand {
        let id = expr.id;
        if self.stop_requested() {
            return Operand {
                id,
                ty: Ty::unknown(),
                normal: false,
            };
        }
        if let Value::Walk(ty) | Value::Composed(ty, _) = &mut value
            && !self.validate_value_application(id, ty, self.lowered.module.expr_span(id))
        {
            // Keep control flow, but never substitute an over-budget type into
            // the next field or render it in a cascading diagnostic.
            *ty = Ty::error();
        }
        let (raw, normal) = match value {
            Value::Checked(ty) => (ty, Some(true)),
            Value::Composed(ty, normal) => (ty, Some(normal)),
            Value::Walk(ty) => (ty, None),
        };
        let mut result = self.semantic_type(&raw);
        let normal = normal.unwrap_or_else(|| {
            self.type_table.insert_expr(id, result.clone());
            !result.is_never() && self.walk_completion(id)
        });
        if !normal {
            result = Ty::builtin(BuiltinType::Never);
        }
        let result = self.constrain_expression(id, result, expr.expected.as_ref());
        let ty = self.semantic_type(&result);
        self.check_call_type_arguments_used(id);
        env.exprs.insert(id, ty.clone());
        self.type_table.insert_expr(id, ty.clone());
        Operand {
            id,
            normal: !ty.is_never(),
            ty,
        }
    }

    fn walk_completion(&mut self, id: ExprId) -> bool {
        completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            id,
            self.cancel,
        )
        .unwrap_or_else(|_| {
            self.stopped = true;
            false
        })
    }

    /// Read the source fact, not a coerced argument or a substituted index
    /// contract. Recovery may have skipped inference for this operand.
    fn checked_operand_normal(&mut self, id: ExprId) -> bool {
        if self.interrupted() {
            return false;
        }
        match self.type_table.expr_type_ref(id) {
            Some(ty) => !ty.is_never(),
            None => self.walk_completion(id),
        }
    }

    /// Use the normalized type from immediate operand inference. Recovery
    /// can return Unknown before visiting the subtree (e.g. depth exhaustion).
    fn operand_completes(&mut self, id: ExprId, ty: &Ty) -> bool {
        if self.cancelled() {
            return false;
        }
        if matches!(ty.kind(), TyKind::Unknown) {
            return self.checked_operand_normal(id);
        }
        !ty.is_never()
    }

    fn infer_array_element(
        &mut self,
        expr: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let source = self.infer_expr_type_expected(expr, env, expected);
        // Never borrows the expected type for coercion but produces no value to store.
        let diverges = source.is_never();
        let element = self.apply_interface_coercion(expr, source, expected, env);
        if !diverges && !self.mode.is_solving() {
            check_script_storage(
                &element,
                || self.lowered.module.expr_span(expr),
                self.diagnostics,
            );
        }
        element
    }

    fn step_expr(&mut self, input: &Expression, env: &mut BodyTypeEnv) -> Step<'a> {
        let expr_id = input.id;
        let expected = input.expected.as_ref();
        if let Some(ty) = self.infer_named_function_value(expr_id, expected) {
            return Step::Done(Value::Checked(ty));
        }
        let expr = self.lowered.module.expr(expr_id);
        let ty = match &expr.kind {
            ExprKind::Name { path }
                if let Some(ResolvedName::UnitConstructor(id)) =
                    self.names.expr_resolution(expr_id) =>
            {
                self.infer_unit_constructor(id, *path, expr_id, env, expected)
            }
            ExprKind::Name { .. } if let Some(ty) = self.infer_associated_const(expr_id, env) => {
                return Step::Done(Value::Checked(ty));
            }
            ExprKind::Missing => {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::ExpectedExpression)
                        .with_span(expr_diagnostic_span(&self.lowered.module, expr_id)),
                );
                Ty::unknown()
            }
            ExprKind::Name { .. }
                if let Some(ty) = self.infer_enum_constructor(
                    expr_id,
                    expr_id,
                    [].into_iter(),
                    env,
                    expected,
                ) =>
            {
                ty
            }
            ExprKind::Name { path } => self
                .names
                .expr_resolution(expr_id)
                .and_then(|resolved| match resolved {
                    ResolvedName::Param(id) => env.params.get(&id).cloned(),
                    ResolvedName::Local(id) => env.locals.get(&id).cloned(),
                    ResolvedName::Const(id) => self.queries().constant_type(id).cloned(),
                    ResolvedName::Static(id) => self.queries().static_type(id).cloned(),
                    ResolvedName::Definition(id) => {
                        if let Some(value) = self.queries().imported_constant(&id) {
                            self.type_table.insert_scalar(expr_id, value.clone());
                            Some(value.ty())
                        } else {
                            self.queries()
                                .imported_static(&id)
                                .map(|item| self.semantic_type(&item.ty))
                        }
                    }
                    ResolvedName::Function(_)
                    | ResolvedName::UnitConstructor(_)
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
                    if let Some(replacement) = self.names.lexical.spellings.get(&expr_id) {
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
                let completes = self.operand_completes(*expr, &ty);
                if completes
                    && self
                        .aggregates
                        .language_trait(protocol)
                        .and_then(|requested| self.record_operator(expr_id, *expr, &ty, requested))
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
                let output = self.annotation(*target);
                let completes = self.operand_completes(*expr, &input);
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
            } => self.infer_range(expr_id, *start, *end, *inclusive, env, expected),
            ExprKind::Binary { lhs, op, rhs } => {
                let expected = expected
                    .filter(|ty| {
                        binary_protocol(*op).is_some() && matches!(ty.kind(), TyKind::Builtin(_))
                    })
                    .cloned();
                return Step::Descend(
                    Expression { id: *lhs, expected },
                    Continuation::Binary(*op, *rhs),
                );
            }
            ExprKind::Call { callee, args, .. } => {
                if let ExprKind::Field { receiver, name } = self.lowered.module.expr(*callee).kind {
                    return Step::Descend(
                        Expression::uncontextualized(receiver),
                        Continuation::Method {
                            callee: *callee,
                            name,
                            args: *args,
                        },
                    );
                }
                if let Some(site) = self.static_trait_call_site(*callee, env)
                    && let Some(ty) = self
                        .infer_trait_method_call_type(expr_id, *callee, site, *args, env, expected)
                {
                    ty
                } else if let Some(ty) =
                    self.infer_enum_constructor(expr_id, *callee, args.iter(), env, expected)
                {
                    ty
                } else if let Some(ty) =
                    self.infer_named_call(expr_id, *callee, *args, env, expected)
                {
                    ty
                } else {
                    return Step::Descend(
                        Expression::uncontextualized(*callee),
                        Continuation::Call(*args),
                    );
                }
            }
            ExprKind::Closure { .. } | ExprKind::AsyncBlock { .. } => {
                self.infer_closure(expr_id, env, expected)
            }
            ExprKind::Field { receiver, name } => {
                return Step::Descend(
                    Expression::uncontextualized(*receiver),
                    Continuation::Field(name),
                );
            }
            ExprKind::Index { receiver, index } => {
                return Step::Descend(
                    Expression::uncontextualized(*receiver),
                    Continuation::Index(*index),
                );
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => return self.step_if(*condition, *then_branch, *else_branch, env, expected),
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
                            return Step::Done(Value::Checked(Ty::unknown()));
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
            ExprKind::Collection {
                target,
                form,
                operands,
            } => self.infer_collection(expr_id, *target, *form, *operands, env, expected),
            ExprKind::ArrayRepeat { value, count } => {
                let member = expected.and_then(Ty::array_element);
                let element = self.infer_array_element(*value, env, member);
                let length_type = Ty::builtin(BuiltinType::U64);
                let actual = self.infer_expr_with_coercion(*count, env, Some(&length_type));
                if self.conflicts(&actual, &length_type) {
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
                        return Step::Done(Value::Checked(Ty::unknown()));
                    }
                    let ty = self.infer_array_element(expr, env, member.or(element_ty.as_ref()));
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
                        return Step::Done(Value::Checked(Ty::unknown()));
                    };
                    if !completes {
                        reachable = false;
                        continue;
                    }
                    if let Some(element_ty) = &mut element_ty {
                        if self.conflicts(&ty, element_ty) {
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
            ExprKind::Return(value) => {
                self.check_return(expr_id, *value, env);
                Ty::builtin(BuiltinType::Never)
            }
            ExprKind::Break(value) => {
                self.check_break(expr_id, *value, env);
                Ty::builtin(BuiltinType::Never)
            }
            ExprKind::Continue => {
                if self.loop_results.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::ContinueOutsideLoop)
                            .with_span(self.lowered.module.expr_span(expr_id)),
                    );
                }
                Ty::builtin(BuiltinType::Never)
            }
            ExprKind::While { condition, body } => {
                self.check_while(*condition, *body, env);
                Ty::builtin(BuiltinType::Unit)
            }
            ExprKind::For {
                pattern,
                iterable,
                body,
            } => {
                self.check_for(*pattern, *iterable, *body, env);
                Ty::builtin(BuiltinType::Unit)
            }
            ExprKind::Loop { body } => self.infer_loop(*body, env, expected),
            ExprKind::Block(block) => self.infer_block_types_expected(*block, env, expected),
        };

        Step::Done(Value::Walk(ty))
    }
}
