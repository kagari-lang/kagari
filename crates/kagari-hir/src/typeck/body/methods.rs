//! Select inherent/trait methods and associated constants, and check interface coercions.
//! Uses visible aggregate contracts and receiver types, recording the chosen semantic
//! operation separately from the original HIR member spelling.

use crate::{
    aggregates::implementations::{ImplementationSearchError, ImplementationSearchLimits},
    hir::{expr::ExprKind, ids::ExprId, ty::TypeKind},
    imports::types::aliases::resolved_alias,
    typeck::{
        BodyTypeEnv, applications, associated_consts,
        body::BodyChecker,
        completion, inference, members,
        table::{
            CallTarget, ResolvedAssociatedConst, ResolvedInterfaceCoercion,
            ResolvedInterfaceImplementation,
        },
        ty,
        ty::{TypeContext, resolve_type_in},
    },
    types::{NominalType, TypeId, TypeSubstitution},
};
use kagari_common::identity::DefinitionKind;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::language::Protocol;

impl<'a> BodyChecker<'a> {
    pub(super) fn infer_expr_with_coercion(
        &mut self,
        expr_id: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&TypeId>,
    ) -> TypeId {
        let source = self.infer_expr_type_expected(expr_id, env, expected);

        self.apply_interface_coercion(expr_id, source, expected, env)
    }

    pub(super) fn apply_interface_coercion(
        &mut self,
        expr_id: ExprId,
        source: TypeId,
        expected: Option<&TypeId>,
        env: &BodyTypeEnv,
    ) -> TypeId {
        // Keep the actual Never fact in the table for control-flow lowering.
        if source.is_never() {
            return expected.cloned().unwrap_or(source);
        }
        if let Some(target @ TypeId::Function { .. }) = expected
            && !matches!(source, TypeId::Function { .. })
            && let Some((interface, signature)) = self.callable_contract(&source, env)
            && !signature.conflicts_with(target)
        {
            self.constrain_types(target, &signature);
            self.type_table
                .insert_callable_coercion(expr_id, source, interface);
            return signature;
        }
        let Some(target @ TypeId::Trait(interface)) = expected else {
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
            source,
            TypeId::Generic(_) | TypeId::Projection { .. } | TypeId::SelfType(_)
        ) {
            // A projected receiver can carry the default body's `Self` in a sibling output.
            // Only the bound-witness path may use that lexical owner.
            let self_owner = match &env.self_type {
                Some(TypeId::SelfType(owner)) => Some(owner),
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
                        if let Some(contract) = self.aggregates.trait_(&bound.declaration) {
                            for member in contract.associated_types.keys() {
                                if !contract.associated_type_parameters.contains_key(member) {
                                    bound.associated_types.entry(*member).or_insert_with(|| {
                                        TypeId::Projection {
                                            receiver: Box::new(source.clone()),
                                            interface: Box::new(declared.clone()),
                                            member: *member,
                                            arguments: vec![],
                                        }
                                    });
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
                        .with_span(self.lowered.module.expr(expr_id).origin.diagnostic_span()),
                    );
                    return source;
                }
            }
        }
        if !source.is_resolved_in(&parameters, None) {
            return source;
        }
        if let TypeId::Trait(child) = &source
            && self
                .aggregates
                .trait_closure(child, &source, self.cancel)
                .is_ok_and(|parents| parents.iter().any(|parent| parent.satisfies(interface)))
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
        match self.aggregates.concrete_interface_implementation(
            self.declarations.definitions(),
            interface,
            &source,
            &env.generic_bounds,
            ImplementationSearchLimits {
                max_checks: 4096,
                max_depth: 64,
            },
            self.cancel,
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
                if !matches!(source, TypeId::Generic(_) | TypeId::Projection { .. })
                    && self.aggregates.intrinsic_implementation(
                        self.declarations.definitions(),
                        interface,
                        &source,
                        &env.generic_bounds,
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
                    .with_span(self.lowered.module.expr(expr_id).origin.diagnostic_span()),
                );
                source
            }
        }
    }

    pub(super) fn infer_inherent_method_call_type(
        &mut self,
        call_expr: ExprId,
        callee: ExprId,
        args: &[ExprId],
        env: &mut BodyTypeEnv,
        expected: Option<&TypeId>,
    ) -> Option<TypeId> {
        let ExprKind::Field { receiver, name } = &self.lowered.module.expr(callee).kind else {
            return None;
        };
        let receiver = *receiver;
        let name = name.clone();
        let receiver_ty = self.infer_expr_type(receiver, env);
        if matches!(
            receiver_ty,
            TypeId::Unknown | TypeId::Error | TypeId::Inference(_)
        ) {
            return None;
        }
        let candidates = self
            .aggregates
            .inherent_methods()
            .filter(|method| method.function.name == name)
            .filter_map(|method| {
                let function = method.function.clone();
                let substitution = members::inherent_method_substitution(
                    self.declarations.definitions(),
                    self.aggregates,
                    method,
                    &receiver_ty,
                    self.lowered.source.module_identity(),
                    self.cancel,
                )?;
                let target = if method
                    .id
                    .unit
                    .matches(self.lowered, self.declarations.definitions())
                {
                    CallTarget::Function(method.id.function().expect("function target"))
                } else {
                    CallTarget::SourceFunction(method.declaration)
                };
                Some((function, substitution, target))
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() != 1 {
            self.infer_call_args(args, env);
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::AmbiguousMethod { name })
                    .with_span(self.lowered.module.expr(callee).origin.diagnostic_span()),
            );
            return Some(TypeId::Error);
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
            && inference::infer(
                &function.return_type,
                expected,
                &function.generic_params,
                &mut substitution,
                self.cancel,
                Some(inference::Context {
                    definitions: self.declarations.definitions(),
                    aggregates: self.aggregates,
                    assumptions: &env.generic_bounds,
                }),
            )
            .is_err()
        {
            return Some(TypeId::Unknown);
        }
        self.type_table
            .insert_call(call_expr, target, Some(receiver));
        let arg_tys = self.infer_bounded_args(
            args,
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
        let suppress_missing = arg_tys.iter().any(|(_, ty)| ty.is_unresolved());
        let type_arguments = self.finish_inferred_arguments(
            &mut substitution,
            &function.generic_params,
            &function.name,
            callee,
            suppress_missing,
        );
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
        self.check_function_arguments(&function, &substitution, callee, &all_args, 1);
        Some(self.record_callable_application(call_expr, &function, &substitution))
    }

    pub(super) fn infer_associated_const(
        &mut self,
        expr: ExprId,
        env: &BodyTypeEnv,
    ) -> Option<TypeId> {
        let ExprKind::Name {
            name,
            explicit_type,
        } = &self.lowered.module.expr(expr).kind
        else {
            return None;
        };
        let context = TypeContext {
            declarations: self.declarations,
            generics: &env.generics,
            self_type: None,
            implementation: None,
        };
        let qualified = match explicit_type.map(|id| &self.lowered.module.type_ref(id).kind) {
            Some(TypeKind::Projection {
                receiver,
                trait_ref,
                member,
                arguments,
            }) if arguments.is_empty() => Some((*receiver, *trait_ref, member)),
            Some(TypeKind::Projection { member, .. }) if member.definition().is_some() => {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidAssociatedConst {
                        name: member.name().to_owned(),
                        reason: "associated constants do not take type arguments".into(),
                    })
                    .with_span(self.lowered.module.expr(expr).origin.diagnostic_span()),
                );
                return Some(TypeId::Error);
            }
            _ => None,
        };
        let (receiver, member, expected_member, requested) = if let Some((
            receiver,
            trait_ref,
            member,
        )) = qualified
        {
            let receiver = if matches!(&self.lowered.module.type_ref(receiver).kind, TypeKind::Named(name) if name == "Self")
            {
                env.self_type.clone().unwrap_or(TypeId::Error)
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
            (
                receiver,
                member.name().to_owned(),
                member.definition(),
                Some(interface),
            )
        } else {
            let (owner, member) = name.rsplit_once("::")?;
            let receiver = if let Some(ty) = explicit_type {
                resolve_type_in(
                    &self.lowered.module,
                    *ty,
                    context,
                    self.type_table,
                    self.cancel,
                )
            } else if owner == "Self" {
                env.self_type.clone().unwrap_or(TypeId::Error)
            } else {
                ty::resolve_named_type(&self.lowered.module, owner, context).ty
            };
            (receiver, member.to_owned(), None, None)
        };
        if receiver.is_unresolved() {
            return None;
        }
        if requested.is_none() && self.names.expr_resolution(expr).is_none() {
            let query = members::MemberQuery {
                definitions: self.declarations.definitions(),
                aggregates: self.aggregates,
                receiver: &receiver,
                assumptions: &env.generic_bounds,
                cancel: self.cancel,
            };
            match associated_consts::select_inherent(
                &query,
                &member,
                self.lowered.source.module_identity(),
            ) {
                Ok(Some((id, item))) => {
                    let span = self.lowered.module.expr(expr).origin.diagnostic_span();
                    if !item.source.unit.matches(self.lowered, query.definitions) {
                        let Some(constant) =
                            self.top_level_index.imported_constants.get(&item.source)
                        else {
                            let reason = if self.const_values.is_none() {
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
                            return Some(TypeId::Error);
                        };
                        self.type_table.insert_scalar(expr, constant.value.clone());
                    }
                    if explicit_type.is_none()
                        && let Some(path) = self.names.qualified_member(expr)
                        && !matches!(receiver, TypeId::Generic(_))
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
                        return Some(TypeId::Error);
                    }
                    applications::validate(
                        applications::ApplicationContext {
                            definitions: query.definitions,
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
                        .with_span(self.lowered.module.expr(expr).origin.diagnostic_span()),
                    );
                    return Some(TypeId::Error);
                }
                Ok(None) => {}
            }
        }
        let mut candidates = Vec::new();
        for interface in self.trait_bounds_for(&receiver, env) {
            if requested.as_ref().is_some_and(|requested| !matches!(requested, TypeId::Trait(required) if interface.satisfies(required))) { continue; }
            let Some(id) = expected_member.or_else(|| {
                self.declarations.definitions().lookup_child(
                    interface.declaration,
                    DefinitionKind::Const,
                    &member,
                    0,
                )
            }) else {
                continue;
            };
            if let Some(signature) = self
                .aggregates
                .trait_(&interface.declaration)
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
            }).with_span(self.lowered.module.expr(expr).origin.diagnostic_span()));
            return Some(TypeId::Error);
        }
        None
    }

    fn reject_exact_trait_call(
        &mut self,
        callee: ExprId,
        args: &[ExprId],
        env: &mut BodyTypeEnv,
        name: &str,
    ) -> TypeId {
        self.infer_call_args(args, env);
        self.diagnostics.push(
            Diagnostic::error(DiagnosticKind::UnknownName { name: name.into() })
                .with_span(self.lowered.module.expr(callee).origin.diagnostic_span()),
        );
        TypeId::Error
    }

    pub(super) fn trait_bounds_for(&self, ty: &TypeId, env: &BodyTypeEnv) -> Vec<NominalType> {
        members::interfaces(
            self.declarations.definitions(),
            self.aggregates,
            ty,
            &env.generic_bounds,
            self.cancel,
        )
    }

    pub(super) fn infer_trait_method_call_type(
        &mut self,
        call_expr: ExprId,
        callee: ExprId,
        args: &[ExprId],
        env: &mut BodyTypeEnv,
        expected: Option<&TypeId>,
    ) -> Option<TypeId> {
        let mut site = match self.trait_call_site(callee, env) {
            Ok(site) => site?,
            Err(name) => return Some(self.reject_exact_trait_call(callee, args, env, &name)),
        };
        let contextual = site.receiver.is_none() && matches!(site.receiver_type, TypeId::Trait(_));
        if let TypeId::Trait(interface) = &site.receiver_type
            && contextual
        {
            let interface = interface.clone();
            site.receiver_type =
                self.infer_trait_owned_self(callee, &interface, &site.name, expected)?;
            site.interface = Some(interface);
        }
        let receiver = site.receiver;
        let name = &site.name;
        let mut trait_types = if let Some(requested) = &site.interface {
            vec![requested.clone()]
        } else {
            let mut available = self.trait_bounds_for(&site.receiver_type, env);
            self.infer_method_interfaces(&site, args, expected, env, &mut available, callee);
            available
        };
        let receiver_ty = site.receiver_type;
        if site.interface.is_none() && receiver.is_none() && args.len() == 1 {
            let candidates = self
                .aggregates
                .traits()
                .filter(|contract| {
                    (Protocol::from_definition(&contract.id, self.declarations.definitions())
                        == Some(Protocol::From)
                        || contract.conversion_adapter.is_some())
                        && contract.methods.iter().any(|method| method.name == *name)
                })
                .map(|contract| contract.id)
                .collect::<Vec<_>>();
            for declaration in candidates {
                let input = self.infer_expr_type(args[0], env);
                let requested = NominalType {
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
        // Arrays support every builtin integer index type. Method selection must
        // apply Index to the actual argument, just like bracket expressions.
        if site.expected_member.is_none()
            && matches!(receiver_ty, TypeId::Array(_))
            && name == "index"
            && args.len() == 1
        {
            let index_ty = self.infer_expr_type(args[0], env);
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
            if let Some(contract) = self.aggregates.trait_(&interface.declaration) {
                for method in &contract.methods {
                    if site
                        .expected_member
                        .map_or_else(|| method.name == *name, |expected| method.id == expected)
                        && method
                            .params
                            .first()
                            .is_some_and(|parameter| parameter.name == "self")
                            == receiver.is_some()
                        && !candidates.contains(&(method.id, interface.clone()))
                    {
                        candidates.push((method.id, interface.clone()));
                    }
                }
            }
        }
        if candidates.is_empty() {
            return site
                .expected_member
                .map(|_| self.reject_exact_trait_call(callee, args, env, name));
        }
        // Applied standard protocols can select a unique RHS implementation.
        // Unrelated same-named traits retain ordinary ambiguity diagnostics.
        if candidates.len() > 1
            && args.len() == 1
            && let Some(protocol) = Protocol::from_definition(
                &candidates[0].1.declaration,
                self.declarations.definitions(),
            )
            && (protocol.binary_operator() || protocol == Protocol::Index)
            && candidates.iter().all(|(_, interface)| {
                Some(interface.declaration) == protocol.definition(self.declarations.definitions())
            })
        {
            let argument = self.infer_expr_type(args[0], env);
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
            self.infer_call_args(args, env);
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::AmbiguousMethod { name: name.clone() })
                    .with_span(self.lowered.module.expr(callee).origin.diagnostic_span()),
            );
            return Some(TypeId::Error);
        }
        let method = self
            .aggregates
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
            .aggregates
            .trait_(&interface.declaration)
            .expect("catalog trait");
        let mut substitution: TypeSubstitution = trait_contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        let self_owner = &method.owner;
        let self_ty = receiver_ty;
        substitution.insert_receiver(*self_owner, self_ty.clone());
        let method_generics = &method.generic_params[trait_contract.generic_params.len()..];
        self.seed_callable_context(callee, method_generics, &method.bounds, &mut substitution);
        self.seed_explicit_arguments(callee, method_generics, &mut substitution);
        let return_pattern = method
            .return_type
            .with_self(self_owner, &self_ty)
            .instantiate(&substitution)
            .with_associated_types(interface, &self_ty);
        if let Some(expected) = expected
            && inference::infer(
                &return_pattern,
                expected,
                method_generics,
                &mut substitution,
                self.cancel,
                Some(inference::Context {
                    definitions: self.declarations.definitions(),
                    aggregates: self.aggregates,
                    assumptions: &env.generic_bounds,
                }),
            )
            .is_err()
        {
            return Some(TypeId::Unknown);
        }
        if proven {
            self.type_table.insert_call(
                call_expr,
                CallTarget::TraitMethod {
                    method: method.id,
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
            .filter(|param| param.name != "self")
            .collect::<Vec<_>>();
        let param_types = params
            .iter()
            .map(|param| {
                self.aggregates.normalize_type(
                    self.declarations.definitions(),
                    &param
                        .ty
                        .with_self(self_owner, &self_ty)
                        .instantiate(&substitution)
                        .with_associated_types(interface, &self_ty),
                )
            })
            .collect::<Vec<_>>();
        let arg_tys = self.infer_bounded_args(
            args,
            param_types.iter().cloned(),
            method_generics,
            &mut substitution,
            &method.bounds,
            env,
        );
        let mut suppress_missing = arg_tys.iter().any(|(_, ty)| ty.is_unresolved());
        for (argument, _) in &arg_tys {
            let Ok(completes) = completion::expr_can_complete(
                &self.lowered.module,
                self.names,
                self.type_table,
                *argument,
                self.cancel,
            ) else {
                return Some(TypeId::Unknown);
            };
            suppress_missing |= !completes;
        }
        let type_arguments = self.finish_inferred_arguments(
            &mut substitution,
            method_generics,
            &method.name,
            callee,
            suppress_missing,
        );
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
                        .instantiate(&substitution)
                        .with_associated_types(interface, &self_ty),
                    constraints
                        .iter()
                        .map(|bound| {
                            let TypeId::Trait(bound) = self.aggregates.normalize_type(
                                self.declarations.definitions(),
                                &TypeId::Trait(bound.clone())
                                    .with_self(self_owner, &self_ty)
                                    .instantiate(&substitution)
                                    .with_associated_types(interface, &self_ty),
                            ) else {
                                unreachable!("trait method bound");
                            };
                            bound
                        })
                        .filter(|constraint| {
                            // Dynamic dispatch already carries the selected interface's
                            // own receiver evidence; this grants no bound to other values.
                            !(matches!(&self_ty, TypeId::Trait(_))
                                && ty == &TypeId::SelfType(*self_owner)
                                && interface.satisfies(constraint))
                        })
                        .collect(),
                )
            })
            .collect();
        self.check_generic_call_bounds(method_generics, &method_bounds, &substitution, env, callee);
        if params.len() != arg_tys.len() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::CallArityMismatch {
                    function_name: name.clone(),
                    expected: params.len(),
                    found: arg_tys.len(),
                })
                .with_span(self.lowered.module.expr(callee).origin.diagnostic_span()),
            );
        }
        for (index, param) in params.iter().enumerate() {
            if self.cancelled() {
                return Some(TypeId::Unknown);
            }
            self.check_arg_type(
                name,
                &param.name,
                self.aggregates.normalize_type(
                    self.declarations.definitions(),
                    &param_types[index].instantiate(&substitution),
                ),
                index,
                &arg_tys,
            );
        }

        let return_type = self.aggregates.normalize_type(
            self.declarations.definitions(),
            &return_pattern.instantiate(&substitution),
        );
        if proven {
            self.record_protocol_application(call_expr, &self_ty, return_type.clone());
        }
        Some(if proven || self.solving {
            return_type
        } else {
            TypeId::Error
        })
    }
}
