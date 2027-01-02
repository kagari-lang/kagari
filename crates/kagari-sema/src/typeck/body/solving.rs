//! Connect expression context, explicit type arguments and annotation holes to the
//! body-local inference solver. Constraints refine temporary variables before checked
//! types are finalized; source diagnostics retain unresolved or conflicting uses.

use crate::{
    aggregates::implementations::{ImplementationSearchError, ImplementationSearchLimits},
    language::semantics::ProtocolSemantics,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, CheckingMode},
        generic_match,
    },
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::observe;
use kagari_hir::{
    collections::HashSet,
    hir::{
        expr::{CallTypeArgs, ExprKind, ExprPath},
        ids::{BlockId, BodyOwner, ExprId, HirOwner, TypeRefId},
        ty::{TypeArguments, TypeKind},
    },
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

#[derive(Clone, Copy)]
pub(super) enum InferenceRoot {
    Block(BlockId),
    Initializer(ExprId),
}

impl InferenceRoot {
    pub(super) fn body_owner(self) -> BodyOwner {
        let HirOwner::Body(owner) = (match self {
            Self::Block(id) => id.owner(),
            Self::Initializer(id) => id.owner(),
        }) else {
            unreachable!("only executable roots are solved");
        };
        owner
    }
}

impl BodyChecker<'_> {
    /// Accumulates inference facts and records cancellation in the private stop state.
    /// Compatibility is diagnosed by the final checking pass, not this constraint pass.
    pub(super) fn constrain_types(&mut self, left: &Ty, right: &Ty) {
        if !self.is_direct() && !self.stop_requested() {
            let left = self.semantic_type(left);
            let right = self.semantic_type(right);
            self.stopped = self.inference.equate(&left, &right, self.cancel).is_err();
        }
    }

    pub(super) fn prepare_call_type_arguments(&mut self, site: ExprId, env: &BodyTypeEnv) {
        if env.exprs.contains_key(&site) {
            return;
        }
        let (callee, types, path_args, unit) = match self.lowered.module.expr(site).kind {
            ExprKind::Call {
                callee,
                type_args: Some(types),
                ..
            } => {
                let unit = matches!(
                    self.names.expr_resolution(callee),
                    Some(ResolvedName::UnitConstructor(_))
                );
                let module = &self.lowered.module;
                if unit
                    && let ExprKind::Name {
                        path: ExprPath::Applied { application, .. },
                    } = module.expr(callee).kind
                {
                    // In `(Tag::<T>)::<U>()` the path owns the substitution.
                    // Check the rejected list without installing it on the callee.
                    let span = types
                        .get(0)
                        .map_or_else(|| module.expr_span(site), |ty| module.type_ref_span(ty));
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::RepeatedConstructorTypeArguments)
                            .with_span(span)
                            .with_related(module.type_ref_span(application)),
                    );
                    for ty in types.iter() {
                        self.annotation(ty);
                    }
                    return;
                }
                (callee, Some(types), None, unit)
            }
            expression => {
                let callee = match expression {
                    ExprKind::Call { callee, .. } => callee,
                    _ => site,
                };
                let module = &self.lowered.module;
                let ExprKind::Name { path } = module.expr(callee).kind else {
                    return;
                };
                let ExprPath::Applied {
                    application,
                    member,
                } = path
                else {
                    return;
                };
                // A unit constructor is itself evaluated as the callee. Prepare
                // its path arguments on that visit, not also on the outer call.
                let unit = match self.names.expr_resolution(callee) {
                    Some(ResolvedName::UnitConstructor(_)) if site == callee => true,
                    _ if self.named_function_target(callee).is_some() => false,
                    _ => return,
                };
                let TypeKind::Generic { arguments, .. } = module.type_ref(application).kind else {
                    return;
                };
                if arguments.bindings().next().is_some() || unit && member.is_some() {
                    let kind = if unit {
                        DiagnosticKind::InvalidStructInitializer {
                            struct_name: path.names(&module.nodes).to_string(),
                            reason: "expected positional type arguments on the constructor name"
                                .into(),
                        }
                    } else {
                        DiagnosticKind::InvalidCallTarget {
                            type_name: "function values accept positional type arguments only"
                                .into(),
                        }
                    };
                    self.diagnostics
                        .push(Diagnostic::error(kind).with_span(module.expr_span(callee)));
                }
                (callee, None, Some(arguments), unit)
            }
        };
        let mut arguments = Vec::new();
        for ty in types
            .into_iter()
            .flat_map(CallTypeArgs::iter)
            .chain(path_args.into_iter().flat_map(TypeArguments::positional))
        {
            arguments.push(self.annotation_with_binding(ty, unit.then_some(callee)));
        }
        self.explicit_arguments.insert(callee, arguments);
        self.used_explicit_arguments.remove(&callee);
    }

    pub(super) fn seed_explicit_arguments(
        &mut self,
        site: ExprId,
        parameters: &[NamedGenericParam],
        substitution: &mut TypeSubstitution,
    ) {
        if let Some(arguments) = self.checked_explicit_arguments(site, Some(parameters.len())) {
            substitution.extend(parameters.iter().cloned().zip(arguments.iter().cloned()));
        }
    }

    /// A deferred method accepts type syntax without selecting a substitution.
    /// Only diagnose arity when the remaining candidates agree on it.
    pub(super) fn checked_explicit_arguments(
        &mut self,
        site: ExprId,
        arity: Option<usize>,
    ) -> Option<&[Ty]> {
        let arguments = self.explicit_arguments.get(&site)?;
        self.used_explicit_arguments.insert(site);
        if let Some(expected) = arity
            && (arguments.is_empty() || arguments.len() != expected)
        {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                    type_name: format!(
                        "expected {expected} type arguments, found {}",
                        arguments.len()
                    ),
                })
                .with_span(self.lowered.module.expr_span(site)),
            );
        }
        Some(arguments)
    }

    pub(super) fn check_call_type_arguments_used(&mut self, site: ExprId) {
        let ExprKind::Call {
            callee,
            type_args: Some(_),
            ..
        } = &self.lowered.module.expr(site).kind
        else {
            return;
        };
        if !self.used_explicit_arguments.contains(callee) {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                    type_name: "this call does not accept explicit type arguments".into(),
                })
                .with_span(self.lowered.module.expr_span(site)),
            );
        }
    }

    pub(super) fn prepare_annotation_holes(&mut self, ty: TypeRefId) {
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            if self.interrupted() {
                return;
            }
            match self.lowered.module.type_ref(ty).kind {
                TypeKind::Named(path) if path.single_name() == Some("_") => {
                    if self.is_direct() {
                        self.require_inference();
                        return;
                    }
                    let inferred = self.inference.annotation_hole(ty);
                    self.type_table.inference_holes.insert(
                        ty,
                        if self.mode.is_solving() {
                            inferred
                        } else {
                            inferred.diagnose_unknowns()
                        },
                    );
                }
                kind => kind.push_children(&mut pending),
            }
        }
    }

    // Nested implementation lookup belongs to the shared inference scan, not
    // a fresh member discovery and proof for each edge in the worklist.
    fn nested_bound_facts(
        &self,
        actual: &Ty,
        interface: &NominalTy,
    ) -> Result<Vec<NominalTy>, ImplementationSearchError> {
        if let TyKind::Trait(receiver) = actual.kind() {
            return self.aggregates.trait_closure(receiver, actual, self.cancel);
        }
        let mut facts =
            self.aggregates
                .assumed_interfaces(actual, self.scope.assumptions(), self.cancel)?;
        // Only operator intrinsics (including Fn and Index) supply type slots.
        if let Some(kind) = Protocol::from_definition(&interface.declaration)
            && kind.operator()
            && let Some(view) = kind.intrinsic_view(self.aggregates, actual)
            && !facts.iter().any(|bound| {
                bound.declaration == view.declaration && bound.arguments == view.arguments
            })
        {
            facts.push(view);
        }
        Ok(facts)
    }

    pub(super) fn constrain_declared_bound(&mut self, actual: &Ty, interface: &NominalTy) {
        if !self.mode.is_solving() {
            return;
        }
        // A unique declaration shape supplies equalities, including through its
        // own bounds. This does not prove applicability: the checked pass still
        // validates all bounds and rejects ambiguity. Nested inference shares
        // one budget independent of the subsequent proof.
        let limits = ImplementationSearchLimits::INFERENCE;
        let mut pending = vec![(actual.clone(), interface.clone(), 0)];
        let mut visited = HashSet::default();
        let mut checks = 0;
        while let Some((actual, interface, depth)) = pending.pop() {
            if self.interrupted() {
                return;
            }
            let actual = self.inference.deep_resolve(&actual);
            let TyKind::Trait(interface) = self
                .inference
                .deep_resolve(&Ty::interface(interface))
                .into_kind()
            else {
                unreachable!("trait inference obligation");
            };
            if depth >= limits.max_depth || !visited.insert((actual.clone(), interface.clone())) {
                continue;
            }
            // Keep the root's checked applications: a unique applicable impl
            // can provide context even when several raw headers match.
            let mut facts = if depth == 0 {
                self.trait_bounds_for(&actual, Some(&interface.declaration))
            } else {
                let Ok(facts) = self.checked_query(self.nested_bound_facts(&actual, &interface))
                else {
                    return;
                };
                facts
            };
            let requested = Ty::interface(interface.clone());
            facts.retain(|bound| {
                bound.declaration == interface.declaration
                    && !self.conflicts(&Ty::interface(bound.clone()), &requested)
            });
            if let [assumed] = facts.as_slice() {
                self.constrain_types(&Ty::interface(assumed.clone()), &requested);
                continue;
            }
            let mut candidates = Vec::new();
            observe::count("sema.inference_scans", 1);
            for candidate in self
                .aggregates
                .inference_candidates(&interface, &actual, self.cancel)
            {
                let Ok(implementation) = candidate else {
                    self.stopped = true;
                    return;
                };
                if self.interrupted() {
                    return;
                }
                observe::count("sema.inference_rows", 1);
                checks += 1;
                if checks > limits.max_checks {
                    return;
                }
                let mut substitution = TypeSubstitution::default();
                for (pattern, supplied) in [
                    (implementation.for_type.clone(), actual.clone()),
                    (
                        Ty::interface(implementation.trait_type.clone()),
                        requested.clone(),
                    ),
                ] {
                    if generic_match::infer(
                        &pattern,
                        &supplied,
                        &implementation.generic_params,
                        &mut substitution,
                        self.cancel,
                        None,
                    )
                    .is_err()
                    {
                        return;
                    }
                }
                let receiver = implementation.for_type.substitute(&substitution);
                let declared = implementation.trait_type.substitute(&substitution);
                if implementation
                    .generic_params
                    .iter()
                    .all(|p| substitution.contains_key(p))
                    && !self.conflicts(&receiver, &actual)
                    && !self.conflicts(&Ty::interface(declared.clone()), &requested)
                {
                    candidates.push((implementation, substitution, declared));
                }
            }
            let [(implementation, substitution, declared)] = candidates.as_slice() else {
                continue;
            };
            self.constrain_types(&Ty::interface(declared.clone()), &requested);
            for (target, bounds) in &implementation.bounds {
                for bound in bounds {
                    let required = bound;

                    pending.push((
                        self.semantic_type(&target.substitute(substitution)),
                        required.substitute(substitution),
                        depth + 1,
                    ));
                }
            }
        }
    }

    /// Check the body under its own bounds. Keep signature projections in
    /// exported metadata, but use their local equalities for every return
    /// (including the implicit tail) and parameter reference. Return a
    /// mismatch for the caller to report only if control reaches the tail.
    pub(crate) fn solve_body(
        &mut self,
        block: BlockId,
        env: &mut BodyTypeEnv,
        function: &TypedFunction,
    ) -> Option<(Ty, Ty)> {
        for param in &function.params {
            let ty = self.semantic_type(&param.ty);
            env.params.insert(param.id, ty);
        }
        let expected = self.semantic_type(&self.expected_return.clone());
        self.expected_return = expected.clone();
        let actual = self.check_root(InferenceRoot::Block(block), env, Some(&expected));
        self.conflicts(&actual, &expected)
            .then_some((actual, expected))
    }

    /// Checks a runtime initializer with the same inference/finalization as a function body.
    pub(crate) fn solve_initializer(
        &mut self,
        expr: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        self.check_root(InferenceRoot::Initializer(expr), env, expected)
    }

    pub(super) fn infer_root(
        &mut self,
        root: InferenceRoot,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        match root {
            InferenceRoot::Block(block) => self.infer_block_types_expected(block, env, expected),
            InferenceRoot::Initializer(expr) => self.infer_expr_with_coercion(expr, env, expected),
        }
    }

    pub(super) fn solve_root(
        &mut self,
        root: InferenceRoot,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let initial_env = env.clone();
        let owner = root.body_owner();
        let checkpoint = self.type_table.checkpoint_body(owner);
        let diagnostic_start = self.diagnostics.len();
        self.mode = CheckingMode::Solving;
        // Roles are fixed expression or binder positions and annotation
        // holes. Each revision links or binds an unresolved root permanently.
        // Allocating a slot or compressing its path cannot trigger a retry.
        loop {
            if self.interrupted() {
                return Ty::unknown();
            }
            let revision = self.inference.revision;
            *env = initial_env.clone();
            self.type_table.restore_checkpoint(owner, &checkpoint);
            self.diagnostics.truncate(diagnostic_start);
            self.propagation_defaults.clear();
            self.infer_root(root, env, expected);
            if self.interrupted() {
                return Ty::unknown();
            }
            if self.inference.revision == revision {
                if self.inference.apply_numeric_defaults() {
                    continue;
                }
                // The enclosing error type is a fallback, never an equality
                // constraint on an independently inferred source error.
                for (source, target) in &self.propagation_defaults {
                    if let TyKind::Infer(_) = self.inference.deep_resolve(source).kind() {
                        self.stopped = self.stopped
                            || self.inference.equate(source, target, self.cancel).is_err();
                    }
                }
                if self.inference.revision != revision {
                    continue;
                }
                if self.inference.apply_never_defaults() {
                    continue;
                }
                break;
            }
        }
        *env = initial_env;
        self.type_table.restore_checkpoint(owner, &checkpoint);
        self.diagnostics.truncate(diagnostic_start);
        self.mode = CheckingMode::Final;
        let result = self.infer_root(root, env, expected);
        self.type_table.inference_holes.clear();
        result
    }

    pub(super) fn inference_variable(&mut self, site: ExprId, slot: usize) -> Ty {
        if self.is_direct() {
            self.require_inference();
        }
        if !self.mode.uses_inference() {
            return Ty::unknown();
        }
        let variable = self.inference.variable(site, slot);
        self.inference.deep_resolve(&variable)
    }

    pub(super) fn expression_context(&mut self, site: ExprId, expected: Option<&Ty>) -> Option<Ty> {
        if !self.mode.uses_inference() {
            return expected.cloned();
        }
        let variable = self.inference.variable(site, 0);
        if let Some(expected) = expected {
            self.constrain_types(&variable, expected);
            let resolved = self.inference.deep_resolve(expected);
            // A sibling can solve a shared hole during this pass. On later
            // passes even the binding annotation already contains its solution.
            if !resolved.contains_interface() {
                return Some(resolved);
            }
            let supplied = self.binding_targets.get(&site).unwrap_or(expected);
            if !supplied.has_infer() {
                return Some(resolved);
            }
            return Some(map_value_targets(supplied, |part| match part.kind() {
                TyKind::Infer(_) => {
                    let inferred = self.inference.deep_resolve(part);
                    Some(map_value_targets(&inferred, hide_interface))
                }
                TyKind::Trait(_) => Some(part.clone()),
                _ => None,
            }));
        }
        let inferred = self.inference.deep_resolve(&variable);
        (!matches!((inferred).kind(), TyKind::Infer(_))).then(|| inference_hint(&inferred))
    }

    pub(super) fn constrain_expression(
        &mut self,
        site: ExprId,
        ty: Ty,
        expected: Option<&Ty>,
    ) -> Ty {
        if !self.mode.uses_inference() {
            return ty;
        }
        // The caller already normalized non-completing expressions to Never.
        if ty.is_never() {
            if let Some(expected) = expected {
                self.inference.defer_never(expected);
            }
            return ty;
        }
        let variable = self.inference.variable(site, 0);
        self.constrain_types(&variable, &ty);
        if let Some(expected) = expected {
            self.constrain_types(expected, &ty);
        }
        let resolved = self.inference.deep_resolve(&ty);
        if self.mode.is_solving() || !resolved.has_infer() {
            return resolved;
        }
        let (sealed, missing) = self.inference.seal_inference(&resolved);
        if missing {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::CannotInferGenericArgument {
                    function_name: "expression".into(),
                    parameter: "type (add an annotation)".into(),
                })
                .with_span(self.lowered.module.expr_span(site)),
            );
        }
        sealed
    }
}

/// Only a function's output is initialized here. Its inputs type the closure
/// parameters and cannot request a conversion. `substitute_once` visits the
/// parameter subtrees before the result; replacing each skips its descendants.
fn map_value_targets(ty: &Ty, mut replace: impl FnMut(&Ty) -> Option<Ty>) -> Ty {
    let mut inputs = 0;
    ty.substitute_once(|part| {
        if inputs != 0 {
            inputs -= 1;
            return Some(part.clone());
        }
        if let TyKind::Function { params, .. } = part.kind() {
            inputs = params.len();
            return None;
        }
        replace(part)
    })
}

/// Inferred facts refine literals and constructors but never authorize boxing.
/// This also applies across solver rounds and inside tuples or nominal arguments.
pub(super) fn inference_hint(ty: &Ty) -> Ty {
    ty.substitute_once(hide_interface)
}

fn hide_interface(ty: &Ty) -> Option<Ty> {
    matches!(ty.kind(), TyKind::Trait(_)).then(Ty::unknown)
}
