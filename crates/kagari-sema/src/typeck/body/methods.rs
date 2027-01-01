//! Select inherent/trait methods and associated constants, and check interface coercions.
//! Uses visible aggregate contracts and receiver types, recording the chosen semantic
//! operation separately from the original HIR member spelling.

use crate::{
    aggregates::implementations::{ImplementationSearchError, ImplementationSearchLimits},
    callable::AppliedCallSignature,
    typeck::{
        BodyTypeEnv, GenericBounds, applications,
        associated_consts::{self, SelectionError},
        body::{
            BodyChecker, bounds::CallOrigin, calls::SelectedParameter, trait_calls::TraitCallSite,
        },
        members,
        queries::SemaQueries,
        table::{
            CallTarget, ResolvedAssociatedConst, ResolvedInterfaceCoercion,
            ResolvedInterfaceImplementation,
        },
    },
    typed_imports::types::aliases::resolved_alias,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_hir::hir::{
    expr::{ExprKind, ExprList},
    ids::ExprId,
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
            && let Some((interface, signature)) = self.callable_contract(&source)
            && !self.conflicts(&signature, target)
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
        let parameters: Vec<_> = self
            .context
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
                    .assumed_interfaces(&source, self.scope.assumptions(), self.cancel);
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
                            limit: ImplementationSearchLimits::PROOF.max_checks,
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
                        let applied = self.semantic_type(&Ty::interface(parent));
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
            &self.scope,
            ImplementationSearchLimits::PROOF,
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
                    self.scope.assumptions(),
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
                        limit: ImplementationSearchLimits::PROOF.max_checks,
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
        receiver_ty: Ty,
        args: ExprList<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        let ExprKind::Field { receiver, name } = self.lowered.module.expr(callee).kind else {
            return None;
        };
        if self.mode.is_solving() {
            self.inference.pending_receiver(&receiver_ty);
        }
        if matches!(
            (receiver_ty).kind(),
            TyKind::Unknown | TyKind::Error | TyKind::Infer(_)
        ) {
            return None;
        }
        let mut methods = self
            .queries()
            .inherent_methods(&receiver_ty, self.cancel)
            .filter_map(Result::ok)
            .filter(|method| method.function.name == name)
            .peekable();
        methods.peek()?;
        let mut query = self.member_query(&receiver_ty);
        let surface;
        let recovered = !self.mode.is_solving() && receiver_ty.has_error();
        if recovered {
            // Only the rigid template, never the holes, may select a signature.
            surface = self.checked_query(query.partial_surface()).ok()??;
            query.receiver = &surface.receiver;
            query.assumptions = &surface.assumptions;
        }
        let importer = self.lowered.source.module_identity();
        let mut deferred = Vec::new();
        let candidates = methods
            .filter_map(|method| {
                let substitution = self
                    .checked_query(query.inherent_method_substitution(method, importer))
                    .ok()?;
                if (recovered
                    || (receiver_ty.has_infer() && receiver_ty.nominal_identity().is_some()))
                    && substitution.is_none()
                    && self
                        .checked_query(
                            self.member_query(&receiver_ty)
                                .inherent_method_may_apply(method, importer),
                        )
                        .ok()?
                {
                    deferred.push(method);
                }
                Some((method, substitution?))
            })
            .collect::<Vec<_>>();

        if candidates.len() > 1 {
            self.infer_call_args(args.iter(), env);
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::AmbiguousMethod {
                    name: name.to_owned(),
                })
                .with_span(self.lowered.module.expr_span(callee)),
            );
            return Some(Ty::error());
        }
        if !deferred.is_empty() {
            // Even a universal match could become ambiguous after filling a hole.
            let arities = deferred
                .into_iter()
                .chain(candidates.iter().map(|(method, _)| *method))
                .map(|method| {
                    method
                        .function
                        .generic_params
                        .iter()
                        .filter(|p| p.owner.authored() == Some(&method.declaration))
                        .count()
                });
            return Some(self.defer_method_call(callee, args, env, arities));
        }
        let (method, mut substitution) = candidates.into_iter().next()?;
        let function = &method.function;
        let explicit_parameters = function
            .generic_params
            .iter()
            .filter(|parameter| !substitution.contains_key(*parameter))
            .cloned()
            .collect::<Vec<_>>();
        let mut receiver_bounds_proven = true;
        if recovered {
            // Start afresh: even a nested rigid binder must not escape lookup.
            let mut actual = TypeSubstitution::default();
            self.infer_substitution(
                &method.owner,
                &receiver_ty,
                &function.generic_params,
                &mut actual,
            )
            .ok()?;
            if function.bounds.values().any(|bounds| !bounds.is_empty()) {
                for parameter in &explicit_parameters {
                    substitution.insert(parameter.identity(), Ty::unknown());
                }
                // A unique signature still constrains its own inputs even when
                // the receiver cannot establish an extra requirement.
                receiver_bounds_proven = self
                    .checked_query(query.bounds_allow(&function.bounds, &substitution, None, true))
                    .ok()?;
            }
            substitution = actual;
        }
        self.seed_callable_context(
            callee,
            &function.generic_params,
            &function.bounds,
            &mut substitution,
        );
        self.seed_explicit_arguments(callee, &explicit_parameters, &mut substitution);
        if receiver_bounds_proven
            && let Some(expected) = expected
            && self
                .infer_substitution(
                    &function.return_type,
                    expected,
                    &function.generic_params,
                    &mut substitution,
                )
                .is_err()
        {
            return Some(Ty::unknown());
        }
        if !recovered {
            let target = if method.id.unit.matches(self.lowered, &self.names.catalog) {
                CallTarget::Function(method.id.function().expect("function target"))
            } else {
                CallTarget::SourceFunction(method.declaration.clone())
            };
            self.type_table
                .insert_call(call_expr, target, Some(receiver));
        }
        let (arg_tys, terminates) = self.infer_bounded_args(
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
        let suppress_missing = terminates || arg_tys.iter().any(|(_, ty)| ty.is_unresolved());
        let Some(type_arguments) = self.finish_inferred_arguments(
            &mut substitution,
            &function.generic_params,
            &function.name,
            callee,
            suppress_missing,
        ) else {
            return Some(Ty::unknown());
        };
        if receiver_bounds_proven {
            self.check_call_bounds(
                &function.bounds,
                &substitution,
                callee,
                Some(CallOrigin {
                    result: (call_expr, &function.return_type),
                    receiver: Some((receiver, &method.owner)),
                }),
            );
        } else {
            self.check_known_method_bounds(substitution.apply_bounds(&function.bounds), callee);
        }
        let mut all_args = Vec::with_capacity(arg_tys.len() + 1);
        all_args.push((receiver, receiver_ty));
        all_args.extend(arg_tys);
        let signature =
            self.check_function_arguments(function, &substitution, call_expr, callee, &all_args);
        if !receiver_bounds_proven {
            return Some(Ty::error());
        }
        if recovered {
            let result = signature.return_type.clone();
            self.type_table.insert_method_template(
                call_expr,
                method.declaration.clone(),
                signature,
            );
            return Some(result);
        }
        self.type_table
            .insert_type_arguments(call_expr, type_arguments);
        Some(self.record_applied_signature(call_expr, signature))
    }

    fn defer_method_call(
        &mut self,
        callee: ExprId,
        args: ExprList<'_>,
        env: &mut BodyTypeEnv,
        mut arities: impl Iterator<Item = usize>,
    ) -> Ty {
        if self.explicit_arguments.contains_key(&callee) {
            let common = arities.next().filter(|first| arities.all(|n| n == *first));
            self.checked_explicit_arguments(callee, common);
        }
        self.infer_call_args(args.iter(), env);
        Ty::error()
    }

    /// Check independent obligations and report whether none had to be deferred.
    fn check_known_method_bounds(&mut self, mut applied: GenericBounds, callee: ExprId) -> bool {
        let mut complete = true;
        applied.retain(|target, bounds| {
            bounds.retain(|bound| {
                let known = !target.is_unresolved() && !bound.is_unresolved();
                complete &= known;
                known
            });
            !bounds.is_empty()
        });
        self.check_generic_call_bounds(&applied, &TypeSubstitution::default(), callee);
        complete
    }

    pub(super) fn infer_associated_const(&mut self, expr: ExprId, env: &BodyTypeEnv) -> Option<Ty> {
        let ExprKind::Name { path } = &self.lowered.module.expr(expr).kind else {
            return None;
        };
        let explicit_type = path.explicit_type();
        let site = self.static_member(expr, env)?;
        let receiver = site.receiver_type;
        let member = site.name;
        let requested = site.interface;
        if requested.is_none() && self.names.expr_resolution(expr).is_none() {
            let query = members::MemberQuery {
                aggregates: self.aggregates,
                receiver: &receiver,
                assumptions: self.scope.assumptions(),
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
                    if explicit_type.is_none() {
                        applications::validate_in_scope(
                            applications::ApplicationContext {
                                declarations: Some(self.declarations),
                                catalog: self.aggregates,
                                receiver: None,
                            },
                            &receiver,
                            &self.scope,
                            span,
                            self.diagnostics,
                            self.cancel,
                        );
                    }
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
                Err(SelectionError::Search(error)) => {
                    self.query_error.set(Some(error));
                    return Some(Ty::error());
                }
                Err(SelectionError::Invalid(reason)) => {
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
        for interface in
            self.trait_bounds_for(&receiver, requested.as_ref().map(|n| &n.declaration))
        {
            if requested
                .as_ref()
                .is_some_and(|required| !interface.satisfies(required))
            {
                continue;
            }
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

    pub(super) fn member_query<'b>(&'b self, receiver: &'b Ty) -> members::MemberQuery<'b> {
        members::MemberQuery {
            aggregates: self.aggregates,
            receiver,
            assumptions: self.scope.assumptions(),
            cancel: self.cancel,
        }
    }

    pub(super) fn trait_bounds_for(
        &self,
        ty: &Ty,
        requested: Option<&DefinitionId>,
    ) -> Vec<NominalTy> {
        self.checked_query(members::interfaces(
            self.aggregates,
            ty,
            requested,
            self.scope.assumptions(),
            None,
            self.cancel,
        ))
        .unwrap_or_default()
    }

    pub(super) fn infer_trait_method_call_type(
        &mut self,
        call_expr: ExprId,
        callee: ExprId,
        mut site: TraitCallSite,
        args: ExprList<'_>,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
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
        let recovered = receiver.is_some()
            && !self.mode.is_solving()
            && site.receiver_type.has_error()
            && matches!(
                site.receiver_type.kind(),
                TyKind::Struct(_)
                    | TyKind::ValueStruct(_)
                    | TyKind::Enum(_)
                    | TyKind::NativeObject(_)
            );
        let mut deferred = Vec::new();
        let (mut trait_types, scope) = if let Some(requested) = &site.interface {
            (vec![requested.clone()], None)
        } else {
            let scope = self
                .checked_query(
                    self.member_query(&site.receiver_type)
                        .method_trait_scope(&self.names.imports),
                )
                .ok()?;
            let available = if recovered {
                let query = self.member_query(&site.receiver_type);
                let surface = self.checked_query(query.partial_surface()).ok()??;
                let mut needs_call = Vec::new();
                let interfaces = self
                    .checked_query(surface.interfaces(&query, &mut needs_call))
                    .ok()?;
                for id in needs_call {
                    if scope.allows(&id)
                        && let Some(contract) = self.queries().trait_signature(&id)
                        && let Some(method) = contract.methods.iter().find(|method| {
                            method.name == *name
                                && method.params.first().is_some_and(|p| p.name == "self")
                        })
                    {
                        deferred.push(method.generic_params.len() - contract.generic_params.len());
                    }
                }
                // Rebind even nested interface arguments before checking inputs.
                // The rigid declaration parameters belong only to discovery.
                interfaces
                    .into_iter()
                    .filter(|interface| scope.allows(&interface.declaration))
                    .map(|interface| interface.substitute(&surface.actual))
                    .collect()
            } else {
                self.implicit_method_interfaces(&site, args, expected, callee, &scope)
            };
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
                if let Some((applied, _)) = self.select_operator(&receiver_ty, requested) {
                    trait_types.retain(|available| available.declaration != applied.declaration);
                    trait_types.push(applied);
                }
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
        if candidates.is_empty() && deferred.is_empty() {
            return None;
        }
        // A known key can disambiguate setter applications before the value
        // has a type. Unrelated same-named traits keep ordinary ambiguity.
        if let Some((_, first)) = candidates.first()
            && let Some(protocol) = Protocol::from_definition(&first.declaration)
            && let Some(input) = args.get(0)
            && match (protocol, args.len()) {
                (Protocol::Index, 1) | (Protocol::IndexSet, 2) => {
                    candidates.len() > 1 || self.mode.is_solving()
                }
                (_, 1) => candidates.len() > 1 && protocol.binary_operator(),
                _ => false,
            }
            && candidates
                .iter()
                .all(|(_, interface)| interface.declaration == first.declaration)
        {
            let indexing = matches!(protocol, Protocol::Index | Protocol::IndexSet);
            let argument = if indexing && matches!(receiver_ty.kind(), TyKind::Array(_)) {
                self.infer_subscript(&receiver_ty, input, env).0
            } else {
                self.infer_expr_type(input, env)
            };
            if indexing
                && self.mode.is_solving()
                && receiver_ty.has_infer()
                && argument.has_infer()
                && self
                    .aggregates
                    .unique_header_for_inference(protocol, &receiver_ty, self.cancel)
                    .is_none()
            {
                // A specialized impl can still appear when the receiver resolves.
                self.infer_call_args(args.iter().skip(1), env);
                return Some(Ty::unknown());
            }
            let applicable = |(_, interface): &(_, NominalTy)| {
                interface
                    .arguments
                    .first()
                    .is_some_and(|input| !self.conflicts(input, &argument))
            };
            if candidates.iter().any(applicable) {
                candidates.retain(applicable);
            } else if self.mode.is_solving() && indexing {
                // For [?T] only the blanket u64 impl may be visible so far.
                // Do not bind its element to a different key's value or result.
                self.infer_call_args(args.iter().skip(1), env);
                return Some(Ty::unknown());
            }
        }
        if candidates.len() <= 1 && !deferred.is_empty() {
            if let Some((id, _)) = candidates.first() {
                let method = self.queries().trait_method(id).expect("catalog method");
                deferred.push(
                    method
                        .generic_params
                        .iter()
                        .filter(|p| p.owner.authored() == Some(id))
                        .count(),
                );
            }
            return Some(self.defer_method_call(callee, args, env, deferred.into_iter()));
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
                self.select_static_trait_interface(callee, &receiver_ty, &interface, name)
            {
                interface = applied;
                true
            } else {
                false
            }
        } else {
            !recovered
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
        // Apply the selected trait to the declaration while method binders
        // are still abstract. An explicit recursive call can permute the
        // caller's own binders. Never substitute its replacements again.
        let outer = substitution.clone();
        let pattern = |ty: &Ty| {
            ty.substitute(&outer)
                .with_associated_types(interface, &self_ty)
        };
        let return_pattern = pattern(&method.return_type);
        self.seed_callable_context(callee, method_generics, &method.bounds, &mut substitution);
        self.seed_explicit_arguments(callee, method_generics, &mut substitution);
        if !recovered
            && let Some(expected) = expected
            && self
                .infer_substitution(
                    &return_pattern,
                    expected,
                    method_generics,
                    &mut substitution,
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
            .map(|(_, param)| self.semantic_type(&pattern(&param.ty)))
            .collect::<Vec<_>>();
        let (arg_tys, terminates) = self.infer_bounded_args(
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
        let suppress_missing = terminates || arg_tys.iter().any(|(_, ty)| ty.is_unresolved());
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
        let apply = |ty: &Ty| {
            ty.substitute(&substitution)
                .with_associated_types(interface, &self_ty)
        };
        let mut method_bounds = GenericBounds::default();
        for (subject, constraints) in &method.bounds {
            let applied = method_bounds.entry(apply(subject)).or_default();
            for constraint in constraints {
                let TyKind::Trait(bound) = self
                    .semantic_type(&apply(&Ty::interface(constraint.clone())))
                    .into_kind()
                else {
                    unreachable!("trait method bound");
                };
                // A dynamic receiver carries its own selected interface.
                if matches!(self_ty.kind(), TyKind::Trait(_))
                    && subject == &Ty::self_type(self_owner.clone())
                    && interface.satisfies(&bound)
                {
                    continue;
                }
                if !applied.contains(&bound) {
                    applied.push(bound);
                }
            }
        }
        let result_available = if recovered {
            // Keep the known outer result (e.g. Iterator::next's Option)
            // without recording a protocol application on an incomplete receiver.
            self.check_known_method_bounds(method_bounds, callee)
        } else {
            self.check_generic_call_bounds(&method_bounds, &TypeSubstitution::default(), callee);
            proven || self.mode.is_solving()
        };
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
        let mut template = (recovered && result_available).then(|| vec![self_ty.clone()]);
        for (index, (ordinal, param)) in params.enumerate() {
            if self.interrupted() {
                return Some(Ty::unknown());
            }
            let parameter = self.semantic_type(&apply(&param.ty));
            if let Some(types) = &mut template {
                types.push(parameter.clone());
            }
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

        if !result_available {
            return Some(Ty::error());
        }
        let return_type = self.semantic_type(&apply(&method.return_type));
        if proven {
            self.record_protocol_application(call_expr, &self_ty, return_type.clone());
        } else if let Some(params) = template {
            self.type_table.insert_method_template(
                call_expr,
                method.id.clone(),
                AppliedCallSignature {
                    params,
                    return_type: return_type.clone(),
                },
            );
        }
        Some(return_type)
    }
}
