//! Connect expression context, explicit type arguments and annotation holes to the
//! body-local inference solver. Constraints refine temporary variables before checked
//! types are finalized; source diagnostics retain unresolved or conflicting uses.

use crate::{
    semantic::signatures::TypedFunction,
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, CheckingMode},
        completion, generic_match,
        ty::{TypeContext, display_type, resolve_type_in},
    },
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_hir::{
    collections::HashSet,
    hir::{
        expr::{CallTypeArgs, ExprKind, ExprPath},
        ids::{BlockId, BodyOwner, ExprId, HirOwner, TypeRefId},
        ty::{TypeArguments, TypeKind},
    },
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{NominalTy, Ty, TyKind};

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
            self.stopped = self.inference.equate(left, right, self.cancel).is_err();
        }
    }

    pub(super) fn prepare_call_type_arguments(&mut self, site: ExprId, env: &BodyTypeEnv) {
        if env.exprs.contains_key(&site) {
            return;
        }
        let (callee, types, path_args) = match self.lowered.module.expr(site).kind {
            ExprKind::Call {
                callee,
                type_args: Some(types),
                ..
            } => (callee, Some(types), None),
            expression => {
                let callee = match expression {
                    ExprKind::Call { callee, .. } => callee,
                    _ => site,
                };
                if self.local_function_id(callee).is_none() {
                    return;
                }
                let ExprKind::Name {
                    path: ExprPath::Applied { application, .. },
                } = &self.lowered.module.expr(callee).kind
                else {
                    return;
                };
                let TypeKind::Generic { arguments, .. } =
                    self.lowered.module.type_ref(*application).kind
                else {
                    return;
                };
                if arguments.bindings().next().is_some() {
                    self.diagnostics.push(Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                        type_name: "local function values accept positional type arguments only".into(),
                    }).with_span(self.lowered.module.expr_span(callee)));
                }
                (callee, None, Some(arguments))
            }
        };
        let mut arguments = Vec::new();
        for ty in types
            .into_iter()
            .flat_map(CallTypeArgs::iter)
            .chain(path_args.into_iter().flat_map(TypeArguments::positional))
        {
            self.prepare_annotation_holes(ty);
            let resolved = resolve_type_in(
                &self.lowered.module,
                ty,
                TypeContext {
                    declarations: self.declarations,
                    generics: &env.generics,
                    self_type: None,
                    implementation: None,
                },
                self.type_table,
                self.cancel,
            );
            if !self.mode.is_solving() && resolved.is_unresolved() {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnknownTypeAnnotation {
                        type_name: display_type(&self.lowered.module, ty),
                    })
                    .with_span(self.lowered.module.type_ref_span(ty)),
                );
            }
            arguments.push(self.normalize_in_scope(
                &resolved,
                env,
                self.lowered.module.type_ref_span(ty),
            ));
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
        let Some(arguments) = self.explicit_arguments.get(&site) else {
            return;
        };
        self.used_explicit_arguments.insert(site);
        if arguments.is_empty() || arguments.len() != parameters.len() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                    type_name: format!(
                        "expected {} type arguments, found {}",
                        parameters.len(),
                        arguments.len()
                    ),
                })
                .with_span(self.lowered.module.expr_span(site)),
            );
        }
        substitution.extend(parameters.iter().cloned().zip(arguments.iter().cloned()));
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

    pub(super) fn constrain_declared_bound(
        &mut self,
        actual: &Ty,
        interface: &NominalTy,
        env: &BodyTypeEnv,
    ) {
        if !self.mode.is_solving() {
            return;
        }
        // A caller's checked bound supplies associated equalities even when its
        // receiver is generic and has no concrete implementation to inspect.
        let assumptions: Vec<_> = self
            .trait_bounds_for(actual, env)
            .into_iter()
            .filter(|bound| {
                bound.declaration == interface.declaration
                    && !Ty::interface(bound.clone())
                        .conflicts_with(&Ty::interface(interface.clone()))
            })
            .collect();
        if let [assumed] = assumptions.as_slice() {
            self.constrain_types(
                &Ty::interface(assumed.clone()),
                &Ty::interface(interface.clone()),
            );
            return;
        }
        // A unique declaration shape supplies equalities, including through its
        // own bounds. This does not prove applicability: the checked pass still
        // validates all bounds and rejects ambiguity. Keep inference traversal
        // within the same candidate/depth limits as implementation validation.
        let mut pending = vec![(actual.clone(), interface.clone(), 0)];
        let mut visited = HashSet::default();
        let mut checks = 0;
        while let Some((actual, interface, depth)) = pending.pop() {
            let actual = self.inference.deep_resolve(&actual);
            let TyKind::Trait(interface) = self
                .inference
                .deep_resolve(&Ty::interface(interface))
                .into_kind()
            else {
                unreachable!("trait inference obligation");
            };
            if depth >= 64 || !visited.insert((actual.clone(), interface.clone())) {
                continue;
            }
            let mut candidates = Vec::new();
            for implementation in self.aggregates.implementations() {
                if self.interrupted() {
                    return;
                }
                if implementation.trait_type.declaration != interface.declaration {
                    continue;
                }
                checks += 1;
                if checks > 4096 {
                    return;
                }
                let mut substitution = TypeSubstitution::default();
                for (pattern, supplied) in [
                    (implementation.for_type.clone(), actual.clone()),
                    (
                        Ty::interface(implementation.trait_type.clone()),
                        Ty::interface(interface.clone()),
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
                    && !receiver.conflicts_with(&actual)
                    && !Ty::interface(declared.clone())
                        .conflicts_with(&Ty::interface(interface.clone()))
                {
                    candidates.push((implementation, substitution, declared));
                }
            }
            let [(implementation, substitution, declared)] = candidates.as_slice() else {
                continue;
            };
            self.constrain_types(
                &Ty::interface(declared.clone()),
                &Ty::interface(interface.clone()),
            );
            for (target, bounds) in &implementation.bounds {
                for bound in bounds {
                    let required = bound;

                    pending.push((
                        self.normalize_header(&target.substitute(substitution)),
                        required.substitute(substitution),
                        depth + 1,
                    ));
                }
            }
        }
    }

    /// Check the body under its own bounds. Keep signature projections in
    /// exported metadata, but use their local equalities for every return
    /// (including the implicit tail) and parameter reference.
    pub(crate) fn solve_body(
        &mut self,
        block: BlockId,
        env: &mut BodyTypeEnv,
        function: &TypedFunction,
    ) -> (Ty, Ty) {
        let span = self.lowered.module.block_span(block);
        for param in &function.params {
            let ty = self.normalize_in_scope(&param.ty, env, span);
            env.params.insert(param.id, ty);
        }
        let expected = self.normalize_in_scope(&self.expected_return.clone(), env, span);
        self.expected_return = expected.clone();
        let actual = self.check_root(InferenceRoot::Block(block), env, Some(&expected));
        (actual, expected)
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
        const MAX_ROUNDS: usize = 128;
        let mut converged = false;
        for _ in 0..MAX_ROUNDS {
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
                converged = true;
                break;
            }
        }
        *env = initial_env;
        self.type_table.restore_checkpoint(owner, &checkpoint);
        self.diagnostics.truncate(diagnostic_start);
        self.mode = CheckingMode::Final;
        if !converged {
            self.diagnostics
                .push(Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                    resource: "body inference rounds",
                    limit: MAX_ROUNDS,
                }));
        }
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
            return Some(self.inference.deep_resolve(expected));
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
        if ty.is_never()
            && let Some(expected) = expected
        {
            self.inference.defer_never(expected);
        }
        let completes = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            site,
            self.cancel,
        )
        .unwrap_or_else(|_| {
            self.stopped = true;
            false
        });
        if completes {
            let variable = self.inference.variable(site, 0);
            self.stopped =
                self.stopped || self.inference.equate(&variable, &ty, self.cancel).is_err();
            if let Some(expected) = expected {
                self.stopped =
                    self.stopped || self.inference.equate(expected, &ty, self.cancel).is_err();
            }
        }
        let resolved = self.inference.deep_resolve(&ty);
        if !self.mode.is_solving() && resolved.has_infer() {
            if completes {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CannotInferGenericArgument {
                        function_name: "expression".into(),
                        parameter: "type (add an annotation)".into(),
                    })
                    .with_span(self.lowered.module.expr_span(site)),
                );
            }
            return resolved.diagnose_unknowns();
        }
        resolved
    }
}

/// Inferred facts refine literals and constructors but never authorize boxing.
/// This also applies across solver rounds and inside tuples or nominal arguments.
pub(super) fn inference_hint(ty: &Ty) -> Ty {
    ty.substitute_once(|ty| matches!((ty).kind(), TyKind::Trait(_)).then(Ty::unknown))
}
