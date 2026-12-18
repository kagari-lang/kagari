//! Resolve callable applications, infer substitutions and check arguments.
//! Successful checks record canonical call targets and applied signatures in TypeTable
//! so downstream lowering need not repeat overload or generic argument selection.

use crate::{
    aggregates::{InherentMethodSignature, implementations::ImplementationSearchError},
    callable::{AppliedCallSignature, CallableSignature},
    language::semantics as traits,
    resolver::resolved::ResolvedName,
    typeck::{
        BodyTypeEnv, GenericBounds,
        body::BodyChecker,
        completion, generic_match, members,
        queries::SemaQueries,
        table::CallTarget,
        trait_solver::BODY_SEARCH_LIMITS,
        ty::{TypeContext, resolve_path_reference},
    },
    typed_imports::{functions::SourceFunction, types::aliases::resolved_alias},
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_hir::hir::{
    expr::{ExprKind, ExprList},
    ids::ExprId,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind, ParameterOrigin};
use kagari_types::{
    language::Protocol,
    ty::{Ty, TyKind},
};
use std::{fmt::Display, iter};

/// A checked call and its parameter slot before filtering implicit receivers.
pub(super) struct SelectedParameter<'a> {
    pub(super) call: ExprId,
    pub(super) ordinal: usize,
    pub(super) receiver: Option<&'a Ty>,
}

impl<'a> BodyChecker<'a> {
    pub(super) fn infer_function_call_type(
        &mut self,
        call_expr: ExprId,
        callee: ExprId,
        args: ExprList<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        if let Some(imported) = self
            .names
            .expr_resolution(callee)
            .and_then(|name| {
                let ResolvedName::Definition(id) = name else {
                    return None;
                };
                // The lexical resolution above already checked access to this identity.
                self.queries().source_function(&id)
            })
            .or_else(|| self.associated_function(callee).map(SourceFunction::from))
        {
            let local = imported.id.unit.matches(self.lowered, &self.names.catalog);
            self.type_table.insert_call(
                call_expr,
                if local {
                    CallTarget::Function(imported.id.function().expect("function target"))
                } else {
                    CallTarget::SourceFunction(imported.declaration.clone())
                },
                None,
            );
            return self.infer_checked_function_call(
                imported.signature,
                call_expr,
                callee,
                args,
                env,
                expected,
            );
        }
        let Some(ResolvedName::Function(id)) = self.names.expr_resolution(callee) else {
            let callee_ty = self.infer_expr_type(callee, env);
            if let TyKind::Function { params, result } = callee_ty.kind() {
                let arguments = self.infer_typed_args(args.iter(), params.iter().cloned(), env);
                self.type_table
                    .insert_call(call_expr, CallTarget::Value, Some(callee));
                self.record_applied_signature(
                    call_expr,
                    AppliedCallSignature {
                        params: params.clone(),
                        return_type: result.as_ref().clone(),
                    },
                );
                self.check_call_arity("closure", params.len(), args.len(), callee);
                for (index, ty) in params.iter().enumerate() {
                    self.check_arg_type(
                        "closure",
                        &format!("arg{index}"),
                        ty,
                        arguments.get(index),
                        None,
                    );
                }
                return result.as_ref().clone();
            }
            if let Some((interface, signature)) = self.callable_contract(&callee_ty, env)
                && let TyKind::Function { params, result } = signature.kind()
            {
                let arguments = self.infer_typed_args(args.iter(), params.iter().cloned(), env);
                self.record_operator(call_expr, callee, &callee_ty, interface, env);
                self.check_call_arity("callable", params.len(), args.len(), callee);
                for (index, ty) in params.iter().enumerate() {
                    self.check_arg_type(
                        "callable",
                        &format!("arg{index}"),
                        ty,
                        arguments.get(index),
                        None,
                    );
                }
                return result.as_ref().clone();
            }
            self.infer_call_args(args.iter(), env);
            let Ok(completes) = completion::expr_can_complete(
                &self.lowered.module,
                self.names,
                self.type_table,
                callee,
                self.cancel,
            ) else {
                return Ty::unknown();
            };
            if !completes {
                self.type_table
                    .insert_call(call_expr, CallTarget::TerminatingCallee, Some(callee));
                return Ty::unknown();
            }
            if !callee_ty.is_unresolved() {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidCallTarget {
                        type_name: self.declarations.display_type(&callee_ty),
                    })
                    .with_span(self.lowered.module.expr_span(callee)),
                );
            }
            return Ty::error();
        };
        let Some(function) = self
            .declarations
            .definition(ResolvedName::Function(id))
            .and_then(|definition| self.queries().fn_signature(definition))
        else {
            self.infer_call_args(args.iter(), env);
            return self.infer_expr_type(callee, env);
        };
        self.type_table
            .insert_call(call_expr, CallTarget::Function(id), None);
        self.infer_checked_function_call(function, call_expr, callee, args, env, expected)
    }

    pub(super) fn associated_owner_shadowed(&self, callee: ExprId) -> bool {
        self.names.qualified_member(callee).is_some_and(|member| {
            !matches!(
                member.owner,
                ResolvedName::TypeAlias(_)
                    | ResolvedName::NativeType(_)
                    | ResolvedName::Struct(_)
                    | ResolvedName::Enum(_)
                    | ResolvedName::Trait(_)
            ) && self
                .declarations
                .imported_types()
                .resolved(&member.owner)
                .is_none()
        })
    }

    /// Resolve associated functions from checked impl members when a primitive
    /// owner or local type has no imported callable name. Lexical bindings win.
    pub(super) fn associated_function(
        &self,
        callee: ExprId,
    ) -> Option<&'a InherentMethodSignature> {
        if self.names.expr_resolution(callee).is_some() || self.associated_owner_shadowed(callee) {
            return None;
        }
        let ExprKind::Name { path } = &self.lowered.module.expr(callee).kind else {
            return None;
        };
        let (owner, member) = path.names(&self.lowered.module.nodes).owner_and_member()?;
        if self
            .names
            .qualified_member(callee)
            .and_then(|member| resolved_alias(self.declarations, &member.owner))
            .is_some_and(|(_, alias)| !alias.parameters.is_empty())
        {
            return None;
        }
        let ty = resolve_path_reference(
            &self.lowered.module,
            owner,
            TypeContext {
                declarations: self.declarations,
                generics: &[],
                self_type: None,
                implementation: None,
            },
            true,
        )
        .ty;
        if ty.is_unresolved() {
            return None;
        }
        let mut selected = None;
        for method in self.queries().inherent_methods(&ty, self.cancel) {
            let method = method.ok()?;
            if method.function.name != member
                || !method.visibility.allows(
                    method.declaration.module(),
                    self.lowered.source.module_identity(),
                )
                || members::inherent_substitution(self.aggregates, method, &ty, self.cancel)
                    .is_none()
            {
                continue;
            }
            if selected.replace(method).is_some() {
                return None;
            }
        }
        selected
    }

    pub(super) fn infer_checked_function_call(
        &mut self,
        function: &impl CallableSignature,
        call_expr: ExprId,
        callee: ExprId,
        args: ExprList<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let mut substitution = self
            .alias_owner_substitution(call_expr, callee)
            .unwrap_or_default();
        let explicit_parameters = function
            .generic_params()
            .iter()
            .filter(|parameter| !substitution.contains_key(*parameter))
            .cloned()
            .collect::<Vec<_>>();
        let empty_bounds = GenericBounds::default();
        let bounds = function.bounds().unwrap_or(&empty_bounds);
        self.seed_callable_context(callee, function.generic_params(), bounds, &mut substitution);
        self.seed_explicit_arguments(callee, &explicit_parameters, &mut substitution);
        if let Some(expected) = expected
            && generic_match::infer(
                function.return_type(),
                expected,
                function.generic_params(),
                &mut substitution,
                self.cancel,
                Some(generic_match::Context {
                    aggregates: self.aggregates,
                    assumptions: &env.generic_bounds,
                }),
            )
            .is_err()
        {
            return Ty::unknown();
        }
        let arg_tys = self.infer_bounded_args(
            args.iter(),
            function.parameters().map(|(_, ty)| ty.clone()),
            function.generic_params(),
            &mut substitution,
            bounds,
            env,
        );
        if self.interrupted() {
            return Ty::unknown();
        }
        let mut suppress_missing = arg_tys.iter().any(|(_, ty)| ty.is_unresolved());
        for (argument, _) in &arg_tys {
            let Ok(completes) = completion::expr_can_complete(
                &self.lowered.module,
                self.names,
                self.type_table,
                *argument,
                self.cancel,
            ) else {
                return Ty::unknown();
            };
            suppress_missing |= !completes;
            if !completes {
                // A terminating argument produces no callable to specialize.
                // Keep concrete constraints from other inputs, but discard fresh
                // placeholders that were introduced only for callback context.
                substitution.retain(|_, ty| {
                    !matches!((self.inference.deep_resolve(ty)).kind(), TyKind::Infer(_))
                });
            }
        }
        let Some(type_arguments) = self.finish_inferred_arguments(
            &mut substitution,
            function.generic_params(),
            function.name(),
            callee,
            suppress_missing,
        ) else {
            return Ty::unknown();
        };
        self.type_table
            .insert_type_arguments(call_expr, type_arguments);
        self.check_generic_call_bounds(
            function.generic_params(),
            bounds,
            &substitution,
            env,
            callee,
        );
        let signature = self.check_function_arguments(
            function,
            &substitution,
            call_expr,
            callee,
            &arg_tys,
            env,
        );
        self.record_applied_signature(call_expr, signature)
    }

    fn alias_owner_substitution(&self, call: ExprId, callee: ExprId) -> Option<TypeSubstitution> {
        let owner = &self.names.qualified_member(callee)?.owner;
        let (_, alias) = resolved_alias(self.declarations, owner)?;
        if !alias.parameters.is_empty() {
            return None;
        }
        let declaration = match self.type_table.call_resolution(call)?.target {
            CallTarget::SourceFunction(id) => id,
            CallTarget::Function(id) => self
                .declarations
                .definition(ResolvedName::Function(id))?
                .clone(),
            _ => return None,
        };
        let method = self.queries().inherent_method_by_id(&declaration)?;
        members::inherent_substitution(self.aggregates, method, &alias.target, self.cancel)
    }

    pub(super) fn apply_callable_signature(
        &mut self,
        function: &impl CallableSignature,
        substitution: &TypeSubstitution,
        env: &BodyTypeEnv,
        site: ExprId,
    ) -> AppliedCallSignature {
        AppliedCallSignature {
            params: function
                .parameters()
                .map(|(_, ty)| self.normalize_applied_type(&ty.substitute(substitution), env, site))
                .collect(),
            return_type: self.normalize_applied_type(
                &function.return_type().substitute(substitution),
                env,
                site,
            ),
        }
    }

    pub(super) fn record_protocol_application(
        &mut self,
        site: ExprId,
        receiver: &Ty,
        return_type: Ty,
    ) {
        let Some(call) = self.type_table.call_resolution(site) else {
            return;
        };
        let CallTarget::TraitMethod { method, interface } = &call.target else {
            return;
        };
        let Some(method) = self.queries().trait_method(method) else {
            return;
        };
        let Some(owner) = self.queries().trait_signature(&method.owner) else {
            return;
        };
        let mut substitution: TypeSubstitution = owner
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        substitution.extend(
            method
                .generic_params
                .iter()
                .skip(owner.generic_params.len())
                .cloned()
                .zip(call.type_arguments),
        );
        substitution.insert_receiver(owner.id.clone(), receiver.clone());
        self.record_applied_signature(
            site,
            AppliedCallSignature {
                params: method
                    .params
                    .iter()
                    .map(|parameter| {
                        self.normalize_header(
                            &parameter
                                .ty
                                .substitute(&substitution)
                                .with_associated_types(interface, receiver),
                        )
                    })
                    .collect(),
                return_type,
            },
        );
    }

    pub(super) fn record_applied_signature(
        &mut self,
        site: ExprId,
        signature: AppliedCallSignature,
    ) -> Ty {
        let result = signature.return_type.clone();
        self.type_table.insert_call_signature(site, signature);
        result
    }

    pub(super) fn check_generic_call_bounds(
        &mut self,
        _parameters: &[NamedGenericParam],
        bounds: &GenericBounds,
        substitution: &TypeSubstitution,
        env: &BodyTypeEnv,
        callee: ExprId,
    ) {
        for (target, constraints) in bounds {
            let receiver = target.substitute(substitution);
            let actual_owned = self.normalize_applied_type(&receiver, env, callee);
            let actual = &actual_owned;
            // A diverging argument produces no value that must satisfy a bound.
            if actual.is_never() {
                continue;
            }
            for constraint in constraints {
                let trait_type = constraint.substitute(substitution);
                self.constrain_declared_bound(actual, &trait_type, env);
                let satisfied = match self.trait_solver.prove(
                    &trait_type,
                    &receiver,
                    Some(&env.generic_bounds),
                    BODY_SEARCH_LIMITS,
                ) {
                    Ok(satisfied) => satisfied,
                    Err(ImplementationSearchError::Cancelled) => return,
                    Err(ImplementationSearchError::LimitExceeded) => {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                                resource: "trait implementation search",
                                limit: 4096,
                            })
                            .with_span(self.lowered.module.expr_span(callee)),
                        );
                        return;
                    }
                };
                if !satisfied
                    && !matches!((actual).kind(), TyKind::Unknown | TyKind::Error)
                    && (!actual.is_unresolved()
                        || Protocol::from_definition(&trait_type.declaration).is_some())
                {
                    let trait_name = self
                        .queries()
                        .trait_signature(&trait_type.declaration)
                        .map(|contract| contract.declaration.name.clone())
                        .or_else(|| trait_type.declaration.name().map(str::to_owned))
                        .unwrap_or_default();
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::GenericBoundNotSatisfied {
                            type_name: self.declarations.display_type(actual),
                            trait_name,
                        })
                        .with_span(self.lowered.module.expr_span(callee)),
                    );
                }
            }
        }
    }

    pub(super) fn check_function_arguments(
        &mut self,
        function: &impl CallableSignature,
        substitution: &TypeSubstitution,
        call: ExprId,
        callee: ExprId,
        arg_tys: &[(ExprId, Ty)],
        env: &BodyTypeEnv,
    ) -> AppliedCallSignature {
        let parameters = function.parameters();
        if parameters.len() != arg_tys.len() {
            let implicit = usize::from(
                self.type_table
                    .call_resolution(call)
                    .is_some_and(|call| call.receiver.is_some()),
            );
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::CallArityMismatch {
                    function_name: function.name().to_owned(),
                    expected: parameters.len().saturating_sub(implicit),
                    found: arg_tys.len().saturating_sub(implicit),
                })
                .with_span(self.lowered.module.expr_span(callee)),
            );
        }
        let signature = self.apply_callable_signature(function, substitution, env, callee);
        let mut receiver = None;
        for (index, ((name, _), ty)) in parameters.zip(&signature.params).enumerate() {
            if self.interrupted() {
                break;
            }
            if index == 0 && name == "self" {
                receiver = Some(ty);
            }
            self.check_arg_type(
                function.name(),
                name,
                ty,
                arg_tys.get(index),
                Some(SelectedParameter {
                    call,
                    ordinal: index,
                    receiver,
                }),
            );
        }
        signature
    }

    pub(super) fn check_arg_type(
        &mut self,
        function_name: &str,
        parameter_name: &str,
        expected: &Ty,
        argument: Option<&(ExprId, Ty)>,
        parameter: Option<SelectedParameter<'_>>,
    ) {
        let Some((arg_expr, found)) = argument else {
            return;
        };
        let Ok(completes) = completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            *arg_expr,
            self.cancel,
        ) else {
            return;
        };
        if !completes {
            return;
        }
        self.constrain_types(expected, found);
        if found.conflicts_with(expected) {
            let site = self.argument_conflict_site(*arg_expr, expected, found);
            let numeric_replacement = self.unquoted_integer(*arg_expr, found, expected);
            let origin = parameter.and_then(|parameter| {
                let definition = self.type_table.call_definition(parameter.call)?;
                Some(Box::new(ParameterOrigin {
                    definition: definition.clone(),
                    ordinal: parameter.ordinal,
                    receiver: parameter
                        .receiver
                        .map(|ty| self.declarations.display_type(ty)),
                }))
            });
            let mut diagnostic = Diagnostic::error(DiagnosticKind::ArgumentTypeMismatch {
                function_name: function_name.to_owned(),
                parameter_name: parameter_name.to_owned(),
                expected: self.declarations.display_type(expected),
                found: self.declarations.display_type(found),
                origin,
                numeric_replacement,
            })
            .with_span(self.lowered.module.expr_span(site));
            if site != *arg_expr {
                // The two type spellings describe the complete argument.
                diagnostic = diagnostic.with_related(self.lowered.module.expr_span(*arg_expr));
            }
            self.diagnostics.push(diagnostic);
        }
    }

    /// Descend only through unambiguous tuple members. A shape mismatch
    /// or several conflicting members belongs to their enclosing expression.
    fn argument_conflict_site(
        &mut self,
        mut site: ExprId,
        mut expected: &Ty,
        mut found: &Ty,
    ) -> ExprId {
        let lowered = self.lowered;
        while let (ExprKind::Tuple(items), TyKind::Tuple(left), TyKind::Tuple(right)) = (
            lowered.module.expr(site).kind,
            expected.kind(),
            found.kind(),
        ) {
            if items.len() != left.len() || items.len() != right.len() {
                break;
            }
            let mut conflict = None;
            for ((item, expected), found) in items.iter().zip(left).zip(right) {
                if self.interrupted() {
                    return site;
                }
                if found.conflicts_with(expected)
                    && conflict.replace((item, expected, found)).is_some()
                {
                    return site;
                }
            }
            let Some(member) = conflict else { break };
            (site, expected, found) = member;
        }
        site
    }

    pub(super) fn finish_inferred_arguments(
        &mut self,
        substitution: &mut TypeSubstitution,
        parameters: &[NamedGenericParam],
        name: impl Display,
        site: ExprId,
        suppress_missing: bool,
    ) -> Option<Vec<Ty>> {
        let mut arguments = Vec::with_capacity(parameters.len());
        for (index, parameter) in parameters.iter().enumerate() {
            if self.mode.uses_inference() && !suppress_missing {
                let variable = self.inference_variable(site, index + 1024);
                if let Some(inferred) = substitution.get(parameter) {
                    self.constrain_types(&variable, inferred);
                }
                let inferred = self.inference.deep_resolve(&variable);
                substitution.insert(parameter.clone(), inferred);
            }
            let inferred = substitution.get(parameter);
            if self.is_direct() && !suppress_missing && inferred.is_none_or(Ty::is_unresolved) {
                self.require_inference();
                return None;
            }
            let unknown = inferred.is_some_and(Ty::contains_unknown);
            if !self.mode.is_solving() && (unknown || (inferred.is_none() && !suppress_missing)) {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CannotInferGenericArgument {
                        function_name: name.to_string(),
                        parameter: parameter.name.clone(),
                    })
                    .with_span(self.lowered.module.expr_span(site)),
                );
            }
            let argument = inferred
                .map(|ty| {
                    if self.mode.is_solving() {
                        ty.clone()
                    } else {
                        ty.diagnose_unknowns()
                    }
                })
                .unwrap_or(Ty::error());
            // Result facts and subsequent member/argument checks consume exactly
            // the same recovery substitution, including previously absent binders.
            substitution.insert(parameter.clone(), argument.clone());
            arguments.push(argument);
        }
        Some(arguments)
    }

    pub(super) fn infer_generic_args(
        &mut self,
        args: impl Iterator<Item = ExprId>,
        parameters: impl Iterator<Item = Ty>,
        generics: &[NamedGenericParam],
        substitution: &mut TypeSubstitution,
        env: &mut BodyTypeEnv,
    ) -> Vec<(ExprId, Ty)> {
        self.infer_bounded_args(
            args,
            parameters,
            generics,
            substitution,
            &Default::default(),
            env,
        )
    }

    pub(super) fn seed_callable_context(
        &mut self,
        site: ExprId,
        generics: &[NamedGenericParam],
        bounds: &GenericBounds,
        substitution: &mut TypeSubstitution,
    ) {
        if !self.mode.uses_inference() || !needs_callable_slots(bounds) {
            return;
        }
        // Later arguments can provide the input type of an earlier callback.
        // Associated equalities also need variables before callback inference:
        // a source's checked Item must constrain the callback's input, rather
        // than recovering an already defaulted numeric type after the call.
        for (index, parameter) in generics.iter().enumerate() {
            let inferred = self.inference_variable(site, index + 1024);
            substitution.entry(parameter.identity()).or_insert(inferred);
        }
    }

    pub(super) fn infer_bounded_args(
        &mut self,
        args: impl Iterator<Item = ExprId>,
        parameters: impl Iterator<Item = Ty>,
        generics: &[NamedGenericParam],
        substitution: &mut TypeSubstitution,
        bounds: &GenericBounds,
        env: &mut BodyTypeEnv,
    ) -> Vec<(ExprId, Ty)> {
        // Explicit arguments and result context have already been applied. A
        // remaining slot may get its type from a later argument, too late to
        // check an earlier callback body or contextual expression in Direct.
        if self.is_direct()
            && generics
                .iter()
                .any(|parameter| substitution.get(parameter).is_none_or(Ty::is_unresolved))
            && needs_callable_slots(bounds)
        {
            self.require_inference();
            return Vec::new();
        }
        let parameters = parameters.collect::<Vec<_>>();
        let mut actual = Vec::new();
        for (index, argument) in args.enumerate() {
            if self.interrupted() {
                break;
            }
            let parameter = parameters.get(index).cloned();
            let callable = parameter
                .as_ref()
                .and_then(|parameter| bounds.get(parameter))
                .and_then(|constraints| constraints.iter().find_map(traits::callable_signature));
            let expected = callable.as_ref().or(parameter.as_ref()).map(|ty| {
                self.normalize_applied_type(
                    &ty.argument_context(substitution, generics),
                    env,
                    argument,
                )
            });
            let ty = if callable.is_some() {
                self.infer_expr_type_expected(argument, env, expected.as_ref())
            } else {
                self.infer_expr_with_coercion(argument, env, expected.as_ref())
            };
            let Ok(completes) = completion::expr_can_complete(
                &self.lowered.module,
                self.names,
                self.type_table,
                argument,
                self.cancel,
            ) else {
                break;
            };
            if completes && let Some(parameter) = parameter.as_ref() {
                let context = parameter.argument_context(substitution, generics);
                self.constrain_types(&context, &ty);
            }
            if completes
                && !generics.is_empty()
                && let Some(parameter) = parameter
                && generic_match::infer(
                    &parameter,
                    &ty,
                    generics,
                    substitution,
                    self.cancel,
                    Some(generic_match::Context {
                        aggregates: self.aggregates,
                        assumptions: &env.generic_bounds,
                    }),
                )
                .is_err()
            {
                break;
            }
            if completes && let Some(callable) = callable {
                let signature = if matches!((ty).kind(), TyKind::Function { .. }) {
                    Some(ty.clone())
                } else {
                    self.callable_contract(&ty, env)
                        .map(|(_, signature)| signature)
                };
                if let Some(signature) = signature {
                    let context = callable.argument_context(substitution, generics);
                    self.constrain_types(&context, &signature);
                    let _ = generic_match::infer(
                        &callable,
                        &signature,
                        generics,
                        substitution,
                        self.cancel,
                        Some(generic_match::Context {
                            aggregates: self.aggregates,
                            assumptions: &env.generic_bounds,
                        }),
                    );
                }
            }
            actual.push((argument, ty));
        }
        // An earlier argument can supply the type that makes its own interface
        // target concrete, or a later argument can supply it. Finish these
        // conversions after collecting substitutions, without inferring any
        // expression again or replacing an already selected conversion.
        if !generics.is_empty() {
            for ((argument, ty), parameter) in actual.iter_mut().zip(&parameters) {
                if self.interrupted() {
                    break;
                }
                if self.type_table.interface_coercion(*argument).is_some() {
                    continue;
                }
                let expected = self.normalize_applied_type(
                    &parameter.argument_context(substitution, generics),
                    env,
                    *argument,
                );
                *ty = self.apply_interface_coercion(*argument, ty.clone(), Some(&expected), env);
            }
        }
        actual
    }

    pub(super) fn infer_typed_args(
        &mut self,
        args: impl Iterator<Item = ExprId>,
        expected: impl Iterator<Item = Ty>,
        env: &mut BodyTypeEnv,
    ) -> Vec<(ExprId, Ty)> {
        self.infer_generic_args(args, expected, &[], &mut Default::default(), env)
    }

    pub(super) fn infer_call_args(
        &mut self,
        args: impl Iterator<Item = ExprId>,
        env: &mut BodyTypeEnv,
    ) -> Vec<(ExprId, Ty)> {
        self.infer_typed_args(args, iter::empty(), env)
    }

    fn check_call_arity(&mut self, name: &str, expected: usize, found: usize, callee: ExprId) {
        if expected != found {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::CallArityMismatch {
                    function_name: name.to_string(),
                    expected,
                    found,
                })
                .with_span(self.lowered.module.expr_span(callee)),
            );
        }
    }
}

fn needs_callable_slots(bounds: &GenericBounds) -> bool {
    bounds.values().flatten().any(|interface| {
        Protocol::from_definition(&interface.declaration) == Some(Protocol::Fn)
            || !interface.associated_types.is_empty()
    })
}
