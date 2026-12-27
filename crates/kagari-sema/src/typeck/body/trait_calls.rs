//! Resolve static and receiver syntax to the same checked trait call path.

use crate::{
    aggregates::implementations::{ImplementationSearchError, search::SelectionOutcome},
    typeck::{
        BodyTypeEnv, body::BodyChecker, generic_match, members::MethodTraitScope,
        queries::SemaQueries, trait_solver::BODY_SEARCH_LIMITS, ty,
    },
    types::{TyExt, TypeSubstitution},
};
use kagari_hir::hir::{
    expr::{ExprKind, ExprList, ExprPath},
    ids::{ExprId, TypeRefId},
    ty::TypeKind,
};
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};

pub(super) struct TraitCallSite {
    pub receiver: Option<ExprId>,
    pub receiver_type: Ty,
    pub name: String,
    pub interface: Option<NominalTy>,
}

impl BodyChecker<'_> {
    /// Refine receiver-only discovery using the named trait method's signature.
    /// For example, `fn deliver(self) -> Packet<D>` requests `Reverse<Receipt>`
    /// in a `Packet<Receipt>` context. A caller's `D` is a valid argument, but an
    /// unbound trait parameter, recovery type or missing impl is never evidence.
    pub(super) fn implicit_method_interfaces(
        &mut self,
        site: &TraitCallSite,
        args: ExprList<'_>,
        expected: Option<&Ty>,
        callee: ExprId,
        scope: &MethodTraitScope<'_>,
    ) -> Vec<NominalTy> {
        let mut available = self.trait_bounds_for(&site.receiver_type, None);
        available.retain(|interface| scope.allows(&interface.declaration));
        if site.receiver_type.is_unresolved() || site.receiver_type.is_never() {
            return available;
        }
        for contract in self.aggregates.traits() {
            if self.interrupted() {
                return available;
            }
            if contract.generic_params.is_empty() || !scope.allows(&contract.id) {
                continue;
            }
            let Some(method) = contract.methods.iter().find(|m| {
                m.name == site.name
                    && m.params.first().is_some_and(|p| p.name == "self") == site.receiver.is_some()
            }) else {
                continue;
            };
            // Candidate discovery reads expression facts from prior solving rounds.
            // Never type an argument with a speculative signature: an unrelated
            // candidate could otherwise commit the wrong literal/closure context.
            let cancel = self.cancel;
            let inputs = method
                .params
                .iter()
                .skip(usize::from(site.receiver.is_some()))
                .zip(args.iter())
                .map(|(param, arg)| (&param.ty, self.inference_variable(arg, 0)));
            let mut substitution = TypeSubstitution::default();
            for (pattern, actual) in expected
                .cloned()
                .map(|ty| (&method.return_type, ty))
                .into_iter()
                .chain(inputs)
            {
                if !actual.is_never()
                    && generic_match::infer(
                        pattern,
                        &actual,
                        &contract.generic_params,
                        &mut substitution,
                        cancel,
                        None,
                    )
                    .is_err()
                {
                    self.stopped = true;
                    return available;
                }
            }
            // A generic impl such as IndexSet<K, u64> may be invisible to
            // receiver-only lookup. Its parent supplies the value context,
            // never proof of the setter application checked below.
            if self.mode.is_solving()
                && args.len() == 2
                && Protocol::from_definition(&contract.id) == Some(Protocol::IndexSet)
                && let [key, value] = contract.generic_params.as_slice()
                && substitution.get(value).is_none_or(Ty::is_unresolved)
                && let Some(key) = substitution.get(key).filter(|ty| !ty.is_unresolved())
                && !available.iter().any(|interface| {
                    interface.declaration == contract.id && interface.arguments.first() == Some(key)
                })
                && let Some(mut read) = self.aggregates.language_trait(Protocol::Index)
            {
                read.arguments.push(key.clone());
                if let Some((_, output)) = self.select_operator(&site.receiver_type, read) {
                    substitution.insert(value.clone(), output);
                }
            }
            let Some(arguments) = contract
                .generic_params
                .iter()
                .map(|p| substitution.get(p).filter(|t| !t.is_unresolved()).cloned())
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let requested = NominalTy {
                declaration: contract.id.clone(),
                arguments,
                associated_types: Default::default(),
            };
            if available.iter().any(|n| n.satisfies(&requested)) {
                available.retain(|n| n.declaration != contract.id || n.satisfies(&requested));
            } else if let SelectionOutcome::Unique(applied) =
                self.prove_declared_call_interface(callee, &site.receiver_type, &requested)
            {
                available.retain(|n| n.declaration != contract.id);
                available.push(applied);
            }
        }
        available
    }

    /// Return the fully substituted selected impl header, not the requested pattern.
    fn prove_declared_call_interface(
        &mut self,
        callee: ExprId,
        receiver: &Ty,
        requested: &NominalTy,
    ) -> SelectionOutcome<NominalTy> {
        match self.trait_solver.declared_interface(
            requested,
            receiver,
            &self.scope,
            BODY_SEARCH_LIMITS,
        ) {
            Ok(applied) => applied,
            Err(ImplementationSearchError::Cancelled) => {
                self.stopped = true;
                SelectionOutcome::Unmatched(None)
            }
            Err(ImplementationSearchError::LimitExceeded) => {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                        resource: "trait implementation search",
                        limit: 4096,
                    })
                    .with_span(self.lowered.module.expr_span(callee)),
                );
                SelectionOutcome::Unmatched(None)
            }
        }
    }

    /// Constrain trait-owned Self from the declared result, without consulting impls.
    pub(super) fn infer_trait_owned_self(
        &mut self,
        callee: ExprId,
        interface: &NominalTy,
        name: &str,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        let contract = self.queries().trait_signature(&interface.declaration)?;
        let method = contract.methods.iter().find(|method| {
            method.name == name
                && !method
                    .params
                    .first()
                    .is_some_and(|param| param.name == "self")
        })?;
        let method_generics = &method.generic_params[contract.generic_params.len()..];
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        for (index, parameter) in method_generics.iter().enumerate() {
            let variable = self.inference_variable(callee, index + 1024);
            substitution.insert(parameter.clone(), variable);
        }
        if let Some(arguments) = self.explicit_arguments.get(&callee) {
            substitution.extend(
                method_generics
                    .iter()
                    .cloned()
                    .zip(arguments.iter().cloned()),
            );
        }
        // This slot belongs to the static callee, not the call result or a method binder.
        let self_ty = self.inference_variable(callee, 2);
        let result = method
            .return_type
            .with_self(&method.owner, &self_ty)
            .substitute(&substitution)
            .with_associated_types(interface, &self_ty);
        if let Some(expected) = expected
            && !expected.is_never()
        {
            self.constrain_types(&result, expected);
        }
        Some(self.inference.deep_resolve(&self_ty))
    }

    /// Select a qualified application after resolving (or contextually inferring)
    /// its receiver. The qualification is a request, never proof of membership.
    pub(super) fn select_static_trait_interface(
        &mut self,
        callee: ExprId,
        receiver: &Ty,
        interface: &NominalTy,
        name: &str,
    ) -> Option<NominalTy> {
        if receiver.is_unresolved() || receiver.is_never() {
            if !self.mode.is_solving() {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CannotInferGenericArgument {
                        function_name: name.to_owned(),
                        parameter: "Self".into(),
                    })
                    .with_span(self.lowered.module.expr_span(callee)),
                );
            }
            return None;
        }
        let mut missing_member = None;
        if !matches!(receiver.kind(), TyKind::Trait(_)) {
            if let Some(applied) = self
                .trait_bounds_for(receiver, Some(&interface.declaration))
                .into_iter()
                .find(|bound| bound.satisfies(interface))
            {
                return Some(applied);
            }
            match self.prove_declared_call_interface(callee, receiver, interface) {
                SelectionOutcome::Unique(applied) => return Some(applied),
                SelectionOutcome::Unmatched(member) => missing_member = member,
                SelectionOutcome::Ambiguous => {}
            }
            if let Some(contract) = self.queries().trait_signature(&interface.declaration)
                && (contract.conversion_adapter.is_some()
                    || Protocol::from_definition(&contract.id).is_some())
                && let Some((applied, _)) = self.select_operator(receiver, interface.clone())
                && applied.satisfies(interface)
            {
                return Some(applied);
            }
        }
        let mut diagnostic = Diagnostic::error(DiagnosticKind::GenericBoundNotSatisfied {
            type_name: self.declarations.display_type(receiver),
            trait_name: self
                .declarations
                .display_type(&Ty::interface(interface.clone())),
        })
        .with_span(self.lowered.module.expr_span(callee));
        if let Some(member) = missing_member {
            diagnostic = diagnostic.with_member(member);
        }
        self.diagnostics.push(diagnostic);
        None
    }

    pub(super) fn trait_call_site(
        &mut self,
        callee: ExprId,
        env: &mut BodyTypeEnv,
    ) -> Option<TraitCallSite> {
        match &self.lowered.module.expr(callee).kind {
            ExprKind::Field { receiver, name } => Some(TraitCallSite {
                receiver: Some(*receiver),
                receiver_type: self.infer_expr_type(*receiver, env),
                name: (*name).to_owned(),
                interface: None,
            }),
            ExprKind::Name { .. } => {
                if self.names.expr_resolution(callee).is_some()
                    || self.associated_owner_shadowed(callee)
                    || self.associated_function(callee).is_some()
                {
                    return None;
                }
                let site = self.static_member(callee, env)?;
                if site.interface.is_some() && matches!(site.receiver_type.kind(), TyKind::Trait(_))
                {
                    return None;
                }
                Some(site)
            }
            _ => None,
        }
    }

    /// Methods and constants share the same owner and qualifier obligations.
    pub(super) fn static_member(
        &mut self,
        expr: ExprId,
        env: &BodyTypeEnv,
    ) -> Option<TraitCallSite> {
        let ExprKind::Name { path } = &self.lowered.module.expr(expr).kind else {
            return None;
        };
        if matches!(path, ExprPath::Applied { member: None, .. }) {
            return None;
        }
        let explicit = path.explicit_type();
        let (receiver_type, name, interface) = match explicit
            .map(|id| self.lowered.module.type_ref(id).kind)
        {
            Some(TypeKind::Projection {
                receiver,
                trait_ref,
                member,
                arguments,
            }) if arguments.is_empty() => {
                let receiver = self.static_receiver(receiver, env);
                let TyKind::Trait(interface) =
                    self.applied_type(trait_ref, Some(&receiver)).into_kind()
                else {
                    return None;
                };
                (receiver, member.to_owned(), Some(interface))
            }
            _ => {
                let (owner, member) = path.names(&self.lowered.module.nodes).owner_and_member()?;
                let receiver = if let Some(id) = explicit {
                    self.static_receiver(id, env)
                } else if owner.single_name() == Some("Self") {
                    env.self_type.clone().unwrap_or(Ty::error())
                } else {
                    ty::resolve_path_reference(&self.lowered.module, owner, self.context, true).ty
                };
                (receiver, member.to_owned(), None)
            }
        };
        (!receiver_type.is_unresolved()).then_some(TraitCallSite {
            receiver: None,
            receiver_type,
            name,
            interface,
        })
    }

    fn static_receiver(&mut self, id: TypeRefId, env: &BodyTypeEnv) -> Ty {
        if matches!(&self.lowered.module.type_ref(id).kind, TypeKind::Named(path) if path.single_name() == Some("Self"))
        {
            env.self_type.clone().unwrap_or(Ty::error())
        } else {
            self.applied_type(id, None)
        }
    }
}
