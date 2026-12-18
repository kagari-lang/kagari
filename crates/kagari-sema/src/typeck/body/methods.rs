//! Select inherent/trait methods and associated constants, and check interface coercions.
//! Uses visible aggregate contracts and receiver types, recording the chosen semantic
//! operation separately from the original HIR member spelling.

use crate::{
    aggregates::implementations::ImplementationSearchError,
    typeck::{
        BodyTypeEnv, applications, associated_consts,
        body::{BodyChecker, calls::SelectedParameter},
        completion, generic_match, members,
        queries::SemaQueries,
        table::{
            CallTarget, ResolvedAssociatedConst, ResolvedInterfaceCoercion,
            ResolvedInterfaceImplementation,
        },
        trait_solver::BODY_SEARCH_LIMITS,
        ty::{self, TypeContext, resolve_type_in},
    },
    typed_imports::types::aliases::resolved_alias,
    types::{TyExt, TypeSubstitution},
};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::{
    expr::{ExprKind, ExprList},
    ids::ExprId,
    ty::TypeKind,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

impl<'a> BodyChecker<'a> {
    pub(super) fn infer_expr_with_coercion(
        &mut self,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let source = self.infer_expr_type_expected(expr_id, env, expected);

        self.apply_interface_coercion(expr_id, source, expected, env)
    }

    pub(super) fn apply_interface_coercion(
        &mut self,
        expr_id: ExprId,
        source: Ty,
        expected: Option<&Ty>,
        env: &BodyTypeEnv,
    ) -> Ty {
        // Keep the actual Never fact in the table for control-flow lowering.
        if source.is_never() {
            return expected.cloned().unwrap_or(source);
        }
        if let Some(target) = expected
            && matches!(target.kind(), TyKind::Function { .. })
            && !matches!((source).kind(), TyKind::Function { .. })
            && let Some((interface, signature)) = self.callable_contract(&source, env)
            && !signature.conflicts_with(target)
        {
            self.constrain_types(target, &signature);
            self.type_table
                .insert_callable_coercion(expr_id, source, interface);
            return signature;
        }
        let Some(target) = expected else {
            return source;
        };
        let TyKind::Trait(interface) = target.kind() else {
            return source;
        };
        if source == *target {
            return source;
        }
        let parameters: Vec<_> = env
            .generics
            .iter()
            .filter_map(|param| self.declarations.generic_type(*param))
            .collect();

        if matches!(
            (source).kind(),
            TyKind::Parameter(_) | TyKind::Projection { .. } | TyKind::SelfType(_)
        ) {
            // A projected receiver can carry the default body's `Self` in a sibling output.
            // Only the bound-witness path may use that lexical owner.
            let self_owner = match (env.self_type).as_ref().map(Ty::kind) {
                Some(TyKind::SelfType(owner)) => Some(owner),
                _ => None,
            };
            if !source.is_resolved_in(&parameters, self_owner) {
                return source;
            }
            let proof =
                self.aggregates
                    .assumed_interfaces(&source, &env.generic_bounds, self.cancel);
            match proof {
                Ok(available) => {
                    for mut bound in available {
                        let declared = bound.clone();
                        if let Some(contract) = self.queries().trait_signature(&bound.declaration) {
                            for member in contract.associated_types.keys() {
                                if !contract.associated_type_parameters.contains_key(member) {
                                    bound.associated_types.entry(member.clone()).or_insert_with(
                                        || {
                                            Ty::new(TyKind::Projection {
                                                receiver: Box::new(source.clone()),
                                                interface: Box::new(declared.clone()),
                                                member: member.clone(),
                                                arguments: vec![],
                                            })
                                        },
                                    );
                                }
                            }
                        }
                        if bound.satisfies(interface) {
                            self.type_table.insert_interface_coercion(
                                expr_id,
                                ResolvedInterfaceCoercion {
                                    implementation: ResolvedInterfaceImplementation::Bound {
                                        interface: bound,
                                    },
                                    concrete_type: source,
                                    interface_type: interface.clone(),
                                },
                            );
                            return target.clone();
                        }
                    }
                }
                Err(ImplementationSearchError::Cancelled) => return source,
                Err(ImplementationSearchError::LimitExceeded) => {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                            resource: "interface bound construction",
                            limit: 4096,
                        })
                        .with_span(self.lowered.module.expr_span(expr_id)),
                    );
                    return source;
                }
            }
        }
        if !source.is_resolved_in(&parameters, None) {
            return source;
        }
        if let TyKind::Trait(child) = source.kind()
            && self
                .aggregates
                .trait_closure(child, &source, self.cancel)
                .is_ok_and(|parents| {
                    parents.into_iter().any(|parent| {
                        if parent.declaration != interface.declaration {
                            return false;
                        }
                        let applied =
                            self.normalize_applied_type(&Ty::interface(parent), env, expr_id);
                        matches!(applied.kind(), TyKind::Trait(view) if view.satisfies(interface))
                    })
                })
        {
            self.type_table.insert_interface_coercion(
                expr_id,
                ResolvedInterfaceCoercion {
                    implementation: ResolvedInterfaceImplementation::Upcast,
                    concrete_type: source,
                    interface_type: interface.clone(),
                },
            );
            return target.clone();
        }
        match self.trait_solver.concrete_implementation(
            interface,
            &source,
            &env.generic_bounds,
            BODY_SEARCH_LIMITS,
        ) {
            Ok(Some((implementation, arguments))) => {
                self.type_table.insert_interface_coercion(
                    expr_id,
                    ResolvedInterfaceCoercion {
                        implementation: ResolvedInterfaceImplementation::Declared {
                            declaration: implementation,
                            arguments,
                        },
                        concrete_type: source,
                        interface_type: interface.clone(),
                    },
                );
                target.clone()
            }
            Ok(None)
                if !matches!(
                    (source).kind(),
                    TyKind::Parameter(_) | TyKind::Projection { .. }
                ) && self.aggregates.intrinsic_implementation(
                    interface,
                    &source,
                    &env.generic_bounds,
                    self.cancel,
                ) =>
            {
                self.type_table.insert_interface_coercion(
                    expr_id,
                    ResolvedInterfaceCoercion {
                        implementation: ResolvedInterfaceImplementation::Intrinsic,
                        concrete_type: source,
                        interface_type: interface.clone(),
                    },
                );
                target.clone()
            }
            Ok(None) | Err(ImplementationSearchError::Cancelled) => source,
            Err(ImplementationSearchError::LimitExceeded) => {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                        resource: "interface implementation search",
                        limit: 4096,
                    })
                    .with_span(self.lowered.module.expr_span(expr_id)),
                );
                source
            }
        }
    }

    pub(super) fn infer_inherent_method_call_type(
        &mut self,
        call_expr: ExprId,
        callee: ExprId,
        args: ExprList<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        let ExprKind::Field { receiver, name } = self.lowered.module.expr(callee).kind else {
            return None;
        };
        let receiver_ty = self.infer_expr_type(receiver, env);
        if matches!(
            (receiver_ty).kind(),
            TyKind::Unknown | TyKind::Error | TyKind::Infer(_)
        ) {
            return None;
        }
        let candidates = self
            .queries()
            .inherent_methods(&receiver_ty, self.cancel)
            .filter_map(Result::ok)
            .filter(|method| method.function.name == name)
            .filter_map(|method| {
                let function = method.function.clone();
                let substitution = members::inherent_method_substitution(
                    self.aggregates,
                    method,
                    &receiver_ty,
                    self.lowered.source.module_identity(),
                    self.cancel,
                )?;
                let target = if method.id.unit.matches(self.lowered, &self.names.catalog) {
                    CallTarget::Function(method.id.function().expect("function target"))
                } else {
                    CallTarget::SourceFunction(method.declaration.clone())
                };
                Some((function, substitution, target))
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() != 1 {
            self.infer_call_args(args.iter(), env);
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::AmbiguousMethod {
                    name: name.to_owned(),
                })
                .with_span(self.lowered.module.expr_span(callee)),
            );
            return Some(Ty::error());
        }
        let (function, mut substitution, target) =
            candidates.into_iter().next().expect("one method");
        let explicit_parameters = function
            .generic_params
            .iter()
            .filter(|parameter| !substitution.contains_key(*parameter))
            .cloned()
            .collect::<Vec<_>>();
        self.seed_callable_context(
            callee,
            &function.generic_params,
            &function.bounds,
            &mut substitution,
        );
        self.seed_explicit_arguments(callee, &explicit_parameters, &mut substitution);
        if let Some(expected) = expected
            && generic_match::infer(
                &function.return_type,
                expected,
                &function.generic_params,
                &mut substitution,
                self.cancel,
                Some(generic_match::Context {
                    aggregates: self.aggregates,
                    assumptions: &env.generic_bounds,
                }),
            )
            .is_err()
        {
            return Some(Ty::unknown());
        }
        self.type_table
            .insert_call(call_expr, target, Some(receiver));
        let arg_tys = self.infer_bounded_args(
            args.iter(),
            function
                .params
                .iter()
                .skip(1)
                .map(|parameter| parameter.ty.clone()),
            &function.generic_params,
            &mut substitution,
            &function.bounds,
            env,
        );
        if self.interrupted() {
            return Some(Ty::unknown());
        }
        let suppress_missing = arg_tys.iter().any(|(_, ty)| ty.is_unresolved());
        let Some(type_arguments) = self.finish_inferred_arguments(
            &mut substitution,
            &function.generic_params,
            &function.name,
            callee,
            suppress_missing,
        ) else {
            return Some(Ty::unknown());
        };
        self.type_table
            .insert_type_arguments(call_expr, type_arguments);
        self.check_generic_call_bounds(
            &function.generic_params,
            &function.bounds,
            &substitution,
            env,
            callee,
        );
        let mut all_args = Vec::with_capacity(arg_tys.len() + 1);
        all_args.push((receiver, receiver_ty));
        all_args.extend(arg_tys);
        let signature = self.check_function_arguments(
            &function,
            &substitution,
            call_expr,
            callee,
            &all_args,
            env,
        );
        Some(self.record_applied_signature(call_expr, signature))
    }

    pub(super) fn infer_associated_const(&mut self, expr: ExprId, env: &BodyTypeEnv) -> Option<Ty> {
        let ExprKind::Name { path } = &self.lowered.module.expr(expr).kind else {
            return None;
        };
        let context = TypeContext {
            declarations: self.declarations,
            generics: &env.generics,
            self_type: None,
            implementation: None,
        };
        let explicit_type = path.explicit_type();
        let qualified = match explicit_type.map(|id| self.lowered.module.type_ref(id).kind) {
            Some(TypeKind::Projection {
                receiver,
                trait_ref,
                member,
                arguments,
            }) if arguments.is_empty() => Some((receiver, trait_ref, member)),

            _ => None,
        };
        let (receiver, member, requested) = if let Some((receiver, trait_ref, member)) = qualified {
            let receiver = if matches!(&self.lowered.module.type_ref(receiver).kind, TypeKind::Named(path) if path.single_name() == Some("Self"))
            {
                env.self_type.clone().unwrap_or(Ty::error())
            } else {
                resolve_type_in(
                    &self.lowered.module,
                    receiver,
                    context,
                    self.type_table,
                    self.cancel,
                )
            };
            let interface = resolve_type_in(
                &self.lowered.module,
                trait_ref,
                context,
                self.type_table,
                self.cancel,
            );
            (receiver, member.to_owned(), Some(interface))
        } else {
            let (owner, member) = path.names(&self.lowered.module.nodes).owner_and_member()?;
            let receiver = if let Some(ty) = explicit_type {
                resolve_type_in(
                    &self.lowered.module,
                    ty,
                    context,
                    self.type_table,
                    self.cancel,
                )
            } else if owner.single_name() == Some("Self") {
                env.self_type.clone().unwrap_or(Ty::error())
            } else {
                ty::resolve_path_reference(&self.lowered.module, owner, context, true).ty
            };
            (receiver, member.to_owned(), None)
        };
        if receiver.is_unresolved() {
            return None;
        }
        if requested.is_none() && self.names.expr_resolution(expr).is_none() {
            let query = members::MemberQuery {
                aggregates: self.aggregates,
                receiver: &receiver,
                assumptions: &env.generic_bounds,
                cancel: self.cancel,
            };
            match associated_consts::select_inherent(
                &query,
                self.queries(),
                &member,
                self.lowered.source.module_identity(),
            ) {
                Ok(Some((id, item))) => {
                    let span = self.lowered.module.expr_span(expr);
                    if !item.source.unit.matches(self.lowered, &self.names.catalog) {
                        let Some(constant) = self.queries().const_value(&id) else {
                            let reason = if self.queries.inputs.const_values.is_none() {
                                "cross-module references in constant initializers are not supported"
                            } else {
                                "the declaring module has no valid checked initializer"
                            };
                            self.diagnostics.push(
                                Diagnostic::error(DiagnosticKind::InvalidAssociatedConst {
                                    name: member,
                                    reason: reason.into(),
                                })
                                .with_span(span),
                            );
                            return Some(Ty::error());
                        };
                        self.type_table.insert_scalar(expr, constant.clone());
                    }
                    if explicit_type.is_none()
                        && let Some(path) = self.names.qualified_member(expr)
                        && !matches!((receiver).kind(), TyKind::Parameter(_))
                        && resolved_alias(self.declarations, &path.owner).map_or_else(
                            || !receiver.is_closed(),
                            |(_, alias)| !alias.parameters.is_empty(),
                        )
                    {
                        self.diagnostics.push(
                            Diagnostic::error(DiagnosticKind::InvalidAssociatedConst {
                                name: member,
                                reason: "generic constant owners require explicit type arguments"
                                    .into(),
                            })
                            .with_span(span),
                        );
                        return Some(Ty::error());
                    }
                    applications::validate(
                        applications::ApplicationContext {
                            declarations: Some(self.declarations),
                            catalog: query.aggregates,
                            receiver: None,
                        },
                        &receiver,
                        &env.generic_bounds,
                        span,
                        self.diagnostics,
                        self.cancel,
                    );
                    let ty = item.ty.clone();
                    self.type_table.insert_associated_const(
                        expr,
                        ResolvedAssociatedConst {
                            receiver,
                            interface: None,
                            member: id,
                        },
                    );
                    return Some(ty);
                }
                Err(reason) => {
                    self.diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidAssociatedConst {
                            name: member,
                            reason: reason.into(),
                        })
                        .with_span(self.lowered.module.expr_span(expr)),
                    );
                    return Some(Ty::error());
                }
                Ok(None) => {}
            }
        }
        let mut candidates = Vec::new();
        for interface in self.trait_bounds_for(&receiver, env) {
            if requested.as_ref().is_some_and(|requested| !matches!((requested).kind(), TyKind::Trait(required) if interface.satisfies(required))) { continue; }
            let Some(id) = self
                .declarations
                .member(&interface.declaration, DefinitionKind::Const, &member, 0)
                .cloned()
            else {
                continue;
            };
            if let Some(signature) = self
                .queries()
                .trait_signature(&interface.declaration)
                .and_then(|contract| contract.associated_consts.get(&id))
                && !candidates
                    .iter()
                    .any(|(candidate, _, _)| candidate == &interface)
            {
                candidates.push((interface, id, signature.ty.clone()));
            }
        }
        if candidates.len() == 1 {
            let (interface, member, ty) = candidates.remove(0);
            self.type_table.insert_associated_const(
                expr,
                ResolvedAssociatedConst {
                    receiver,
                    interface: Some(interface),
                    member,
                },
            );
            return Some(ty);
        }
        if candidates.len() > 1 || requested.is_some() {
            self.diagnostics.push(Diagnostic::error(DiagnosticKind::InvalidAssociatedConst { name: member,
                reason: "requires a unique constant from a satisfied trait; use a qualified path to disambiguate".into(),
            }).with_span(self.lowered.module.expr_span(expr)));
            return Some(Ty::error());
        }
        None
    }

    pub(super) fn trait_bounds_for(&self, ty: &Ty, env: &BodyTypeEnv) -> Vec<NominalTy> {
        members::interfaces(self.aggregates, ty, &env.generic_bounds, self.cancel)
    }

    pub(super) fn infer_trait_method_call_type(
        &mut self,
        call_expr: ExprId,
        callee: ExprId,
        args: ExprList<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        let mut site = self.trait_call_site(callee, env)?;
        let contextual =
            site.receiver.is_none() && matches!((site.receiver_type).kind(), TyKind::Trait(_));
        if let TyKind::Trait(interface) = site.receiver_type.kind()
            && contextual
        {
            let interface = interface.clone();
            site.receiver_type =
                self.infer_trait_owned_self(callee, &interface, &site.name, expected)?;
            site.interface = Some(interface);
        }
        let receiver = site.receiver;
        let name = &site.name;
        let (mut trait_types, scope) = if let Some(requested) = &site.interface {
            (vec![requested.clone()], None)
        } else {
            let scope = members::MemberQuery {
                aggregates: self.aggregates,
                receiver: &site.receiver_type,
                assumptions: &env.generic_bounds,
                cancel: self.cancel,
            }
            .method_trait_scope(&self.names.imports);
            let available =
                self.implicit_method_interfaces(&site, args, expected, env, callee, &scope);
            (available, Some(scope))
        };
        let receiver_ty = site.receiver_type;
        if let Some(scope) = &scope
            && receiver.is_none()
            && args.len() == 1
        {
            let candidates = self
                .aggregates
                .traits()
                .filter(|contract| {
                    scope.allows(&contract.id)
                        && (Protocol::from_definition(&contract.id) == Some(Protocol::From)
                            || contract.conversion_adapter.is_some())
                        && contract.methods.iter().any(|method| method.name == *name)
                })
                .map(|contract| contract.id.clone())
                .collect::<Vec<_>>();
            for declaration in candidates {
                let input = self.infer_expr_type(args.get(0).expect("one argument"), env);
                let requested = NominalTy {
                    declaration,
                    arguments: vec![input],
                    associated_types: Default::default(),
                };
                if let Some((applied, _)) = self.select_operator(&receiver_ty, requested, env) {
                    trait_types.retain(|available| available.declaration != applied.declaration);
                    trait_types.push(applied);
                }
            }
        }
        // Explicit array methods select Index for the actual argument even
        // when the corresponding integer subscript uses builtin storage.
        if matches!((receiver_ty).kind(), TyKind::Array(_)) && name == "index" && args.len() == 1 {
            let index_ty = self.infer_expr_type(args.get(0).expect("one argument"), env);
            let protocol = Protocol::Index;
            let mut requested = self.aggregates.language_trait(protocol)?;
            requested.arguments.push(index_ty);
            if let Some((interface, _)) = self.select_operator(&receiver_ty, requested, env) {
                trait_types.retain(|candidate| candidate.declaration != interface.declaration);
                trait_types.push(interface);
            }
        }
        let mut candidates = Vec::new();
        for interface in trait_types {
            if let Some(contract) = self.queries().trait_signature(&interface.declaration) {
                for method in &contract.methods {
                    if method.name == *name
                        && method
                            .params
                            .first()
                            .is_some_and(|parameter| parameter.name == "self")
                            == receiver.is_some()
                        && !candidates.contains(&(method.id.clone(), interface.clone()))
                    {
                        candidates.push((method.id.clone(), interface.clone()));
                    }
                }
            }
        }
        if candidates.is_empty() {
            return None;
        }
        // Applied standard protocols can select a unique RHS implementation.
        // Unrelated same-named traits retain ordinary ambiguity diagnostics.
        if candidates.len() > 1
            && args.len() == 1
            && let Some(protocol) = Protocol::from_definition(&candidates[0].1.declaration)
            && (protocol.binary_operator() || protocol == Protocol::Index)
            && candidates.iter().all(|(_, interface)| {
                Protocol::from_definition(&interface.declaration) == Some(protocol)
            })
        {
            let argument = self.infer_expr_type(args.get(0).expect("one argument"), env);
            let applicable: Vec<_> = candidates
                .iter()
                .filter(|(_, interface)| {
                    interface
                        .arguments
                        .first()
                        .is_some_and(|input| !input.conflicts_with(&argument))
                })
                .cloned()
                .collect();
            if !applicable.is_empty() {
                candidates = applicable;
            }
        }
        if candidates.len() != 1 {
            self.infer_call_args(args.iter(), env);
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::AmbiguousMethod { name: name.clone() })
                    .with_span(self.lowered.module.expr_span(callee)),
            );
            return Some(Ty::error());
        }
        let method = self
            .queries()
            .trait_method(&candidates[0].0)
            .expect("catalog method")
            .clone();
        let name = &method.name;
        let mut interface = candidates[0].1.clone();
        let proven = if site.interface.is_some() {
            if let Some(applied) =
                self.select_static_trait_interface(callee, &receiver_ty, &interface, env, name)
            {
                interface = applied;
                true
            } else {
                false
            }
        } else {
            true
        };
        let interface = &interface;
        let trait_contract = self
            .queries()
            .trait_signature(&interface.declaration)
            .expect("catalog trait");
        let mut substitution: TypeSubstitution = trait_contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        let self_owner = &method.owner;
        let self_ty = receiver_ty;
        substitution.insert_receiver(self_owner.clone(), self_ty.clone());
        let method_generics = &method.generic_params[trait_contract.generic_params.len()..];
        self.seed_callable_context(callee, method_generics, &method.bounds, &mut substitution);
        self.seed_explicit_arguments(callee, method_generics, &mut substitution);
        let return_pattern = method
            .return_type
            .with_self(self_owner, &self_ty)
            .substitute(&substitution)
            .with_associated_types(interface, &self_ty);
        if let Some(expected) = expected
            && generic_match::infer(
                &return_pattern,
                expected,
                method_generics,
                &mut substitution,
                self.cancel,
                Some(generic_match::Context {
                    aggregates: self.aggregates,
                    assumptions: &env.generic_bounds,
                }),
            )
            .is_err()
        {
            return Some(Ty::unknown());
        }
        if proven {
            self.type_table.insert_call(
                call_expr,
                CallTarget::TraitMethod {
                    method: method.id.clone(),
                    interface: interface.clone(),
                },
                receiver,
            );
        }
        if proven && receiver.is_none() {
            self.type_table
                .insert_protocol_receiver(call_expr, self_ty.clone());
        }
        let params = method
            .params
            .iter()
            .enumerate()
            .filter(|(_, param)| param.name != "self");
        let param_types = params
            .clone()
            .map(|(_, param)| {
                self.normalize_applied_type(
                    &param
                        .ty
                        .with_self(self_owner, &self_ty)
                        .substitute(&substitution)
                        .with_associated_types(interface, &self_ty),
                    env,
                    callee,
                )
            })
            .collect::<Vec<_>>();
        let arg_tys = self.infer_bounded_args(
            args.iter(),
            param_types.iter().cloned(),
            method_generics,
            &mut substitution,
            &method.bounds,
            env,
        );
        if self.interrupted() {
            return Some(Ty::unknown());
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
                return Some(Ty::unknown());
            };
            suppress_missing |= !completes;
        }
        let Some(type_arguments) = self.finish_inferred_arguments(
            &mut substitution,
            method_generics,
            &method.name,
            callee,
            suppress_missing,
        ) else {
            return Some(Ty::unknown());
        };
        if proven {
            self.type_table
                .insert_type_arguments(call_expr, type_arguments);
        }
        let method_bounds = method
            .bounds
            .iter()
            .map(|(ty, constraints)| {
                (
                    ty.with_self(self_owner, &self_ty)
                        .substitute(&substitution)
                        .with_associated_types(interface, &self_ty),
                    constraints
                        .iter()
                        .map(|bound| {
                            let TyKind::Trait(bound) = self
                                .normalize_header(
                                    &Ty::interface(bound.clone())
                                        .with_self(self_owner, &self_ty)
                                        .substitute(&substitution)
                                        .with_associated_types(interface, &self_ty),
                                )
                                .into_kind()
                            else {
                                unreachable!("trait method bound");
                            };
                            bound
                        })
                        .filter(|constraint| {
                            // Dynamic dispatch already carries the selected interface's
                            // own receiver evidence; this grants no bound to other values.
                            !(matches!((self_ty).kind(), TyKind::Trait(_))
                                && ty == &Ty::self_type(self_owner.clone())
                                && interface.satisfies(constraint))
                        })
                        .collect(),
                )
            })
            .collect();
        self.check_generic_call_bounds(method_generics, &method_bounds, &substitution, env, callee);
        if param_types.len() != arg_tys.len() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::CallArityMismatch {
                    function_name: name.clone(),
                    expected: param_types.len(),
                    found: arg_tys.len(),
                })
                .with_span(self.lowered.module.expr_span(callee)),
            );
        }
        for (index, (ordinal, param)) in params.enumerate() {
            if self.interrupted() {
                return Some(Ty::unknown());
            }
            let parameter = self.normalize_applied_type(
                &param_types[index].substitute(&substitution),
                env,
                callee,
            );
            self.check_arg_type(
                name,
                &param.name,
                &parameter,
                arg_tys.get(index),
                proven.then_some(SelectedParameter {
                    call: call_expr,
                    ordinal,
                    receiver: receiver.map(|_| &self_ty),
                }),
            );
        }

        let return_type =
            self.normalize_applied_type(&return_pattern.substitute(&substitution), env, callee);
        if proven {
            self.record_protocol_application(call_expr, &self_ty, return_type.clone());
        }
        Some(if proven || self.mode.is_solving() {
            return_type
        } else {
            Ty::error()
        })
    }
}
