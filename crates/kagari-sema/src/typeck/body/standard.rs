//! Check Result/Option-style propagation using validated language declarations.
//! Records branch/payload/return conversion facts for later lowering of propagation
//! operators; analysis does not perform the early return itself.

use crate::{
    callable::AppliedCallSignature,
    typeck::{
        BodyTypeEnv,
        body::{BodyChecker, ClosureReturn},
        completion, generic_match,
        queries::SemaQueries,
        table::{
            CallTarget, ResolvedCall,
            propagation::{Propagation, ResolvedPropagation},
        },
    },
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_hir::hir::{expr::ExprKind, ids::ExprId};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::{Protocol, binding},
    ty::{NominalTy, Ty, TyKind},
};
use std::slice;

impl BodyChecker<'_> {
    /// A completed branch can supply the missing payload type of a sibling None.
    /// Only result expressions participate; unrelated incomplete locals remain errors.
    pub(super) fn refine_standard_tail(
        &mut self,
        site: ExprId,
        expected: &Ty,
        env: &mut BodyTypeEnv,
    ) {
        let mut pending = vec![site];
        while let Some(site) = pending.pop() {
            if self.interrupted() {
                return;
            }
            let Some(mut actual) = self.type_table.expr_type(site) else {
                continue;
            };
            if actual.conflicts_with(expected) {
                continue;
            }
            actual.recover_from(expected);
            if self.type_table.enum_constructor(site).is_some() && !actual.is_unresolved() {
                let span = self.lowered.module.expr_span(site);
                self.diagnostics.retain(|d| {
                    !(d.span == Some(span)
                        && matches!(d.kind, DiagnosticKind::CannotInferGenericArgument { .. }))
                });
            }
            match &self.lowered.module.expr(site).kind {
                ExprKind::Block(block) => {
                    pending.extend(self.lowered.module.block(*block).tail_expr())
                }
                ExprKind::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    pending.extend(self.lowered.module.block(*then_branch).tail_expr());
                    pending.extend(else_branch.iter().copied());
                }
                _ => {}
            }
            self.type_table.insert_expr(site, actual.clone());
            env.exprs.insert(site, actual);
        }
    }
}

impl BodyChecker<'_> {
    pub(super) fn infer_propagation(
        &mut self,
        site: ExprId,
        operand: ExprId,
        env: &mut BodyTypeEnv,
        expected: Option<&Ty>,
    ) -> Ty {
        let direct = self.is_direct();
        let slots = (!direct).then(|| {
            let output = self.inference_variable(site, 2048);
            let residual = self.inference_variable(site, 2049);
            if let Some(expected) = expected {
                self.constrain_types(&output, expected);
            }
            (output, residual)
        });
        let ty = self.infer_expr_type(operand, env);
        if !completion::expr_can_complete(
            &self.lowered.module,
            self.names,
            self.type_table,
            operand,
            self.cancel,
        )
        .unwrap_or_else(|_| {
            self.stopped = true;
            false
        }) {
            return Ty::unknown();
        }
        let Some(mut requested) = self.aggregates.language_trait(Protocol::Try) else {
            return Ty::error();
        };
        let Some(output_id) = self
            .declarations
            .member(
                &requested.declaration,
                DefinitionKind::AssociatedType,
                "Output",
                0,
            )
            .cloned()
        else {
            return Ty::error();
        };
        let Some(residual_id) = self
            .declarations
            .member(
                &requested.declaration,
                DefinitionKind::AssociatedType,
                "Residual",
                0,
            )
            .cloned()
        else {
            return Ty::error();
        };
        if let Some((output, residual)) = &slots {
            requested
                .associated_types
                .insert(output_id.clone(), output.clone());
            requested
                .associated_types
                .insert(residual_id.clone(), residual.clone());
            self.constrain_declared_bound(&ty, &requested, env);
        }
        let ty = self.inference.deep_resolve(&ty);
        let Some((interface, _)) = self.select_operator(
            &ty,
            self.aggregates.language_trait(Protocol::Try).unwrap(),
            env,
        ) else {
            let Some((output, _)) = slots else {
                self.require_inference();
                return Ty::unknown();
            };
            if !ty.is_unresolved() {
                self.propagation_bound_error(site, &ty, "Try".into());
            }
            return self.inference.deep_resolve(&output);
        };
        let projection_interface = interface.clone();
        let mut outputs = Vec::new();
        for (member, placeholder) in [
            (output_id.clone(), slots.as_ref().map(|(output, _)| output)),
            (residual_id, slots.as_ref().map(|(_, residual)| residual)),
        ] {
            let value = interface
                .associated_types
                .get(&member)
                .cloned()
                .unwrap_or_else(|| {
                    self.normalize_header(&Ty::new(TyKind::Projection {
                        receiver: Box::new(ty.clone()),
                        interface: Box::new(projection_interface.clone()),
                        member,
                        arguments: vec![],
                    }))
                });
            if let Some(placeholder) = placeholder {
                self.constrain_types(placeholder, &value);
            }
            outputs.push(self.inference.deep_resolve(&value));
        }
        let output = outputs[0].clone();
        let residual = outputs[1].clone();
        if direct
            && [&output, &residual, &self.expected_return]
                .into_iter()
                .any(|ty| ty.is_unresolved() || ty.contains_projection())
        {
            self.require_inference();
            return Ty::unknown();
        }
        if self.expected_return == Ty::unknown() && !self.closure_returns.is_empty() {
            self.expected_return = self.propagation_return_context(&ty, &output_id);
        }
        let target = self.expected_return.clone();
        let Some(mut requested) = self.aggregates.language_trait(Protocol::FromResidual) else {
            return Ty::error();
        };
        requested.arguments.push(residual.clone());
        self.constrain_declared_bound(&target, &requested, env);
        self.defer_residual_conversions(&target, &requested);
        let requested = match self
            .inference
            .deep_resolve(&Ty::interface(requested))
            .into_kind()
        {
            TyKind::Trait(interface) => interface,
            _ => unreachable!(),
        };
        let target = self.inference.deep_resolve(&target);
        let Some((residual_interface, _)) = self.select_operator(&target, requested.clone(), env)
        else {
            if !residual.is_unresolved() && !target.is_unresolved() {
                self.propagation_bound_error(
                    site,
                    &target,
                    format!(
                        "FromResidual<{}>",
                        self.declarations.display_type(&residual)
                    ),
                );
            }
            return output;
        };
        let Some(branch) = self.propagation_call(&ty, &interface, "branch") else {
            return Ty::error();
        };
        let Some(from_residual) =
            self.propagation_call(&target, &residual_interface, "from_residual")
        else {
            return Ty::error();
        };
        let Some(control_flow) = self
            .declarations
            .canonical_source_name(&binding::control_flow_declaration())
            .cloned()
        else {
            return Ty::error();
        };
        let expected_branch = Ty::enumeration(NominalTy {
            declaration: control_flow.clone(),
            arguments: vec![residual.clone(), output.clone()],
            associated_types: Default::default(),
        });
        if branch.signature.as_ref().is_none_or(|signature| {
            signature.params != [ty.clone()] || signature.return_type != expected_branch
        }) || from_residual.signature.as_ref().is_none_or(|signature| {
            signature.params != [residual.clone()] || signature.return_type != target
        }) {
            self.propagation_bound_error(site, &ty, "checked Try/FromResidual signatures".into());
            return Ty::error();
        }
        let Some(enumeration) = self.queries().enum_signature(&control_flow) else {
            return Ty::error();
        };
        let Some(break_variant) = enumeration
            .variants
            .iter()
            .find(|variant| variant.name == "Break")
        else {
            return Ty::error();
        };
        let Some(continue_variant) = enumeration
            .variants
            .iter()
            .find(|variant| variant.name == "Continue")
        else {
            return Ty::error();
        };
        if enumeration.generic_params.len() != 2
            || enumeration.variants.len() != 2
            || break_variant.payload != [Ty::parameter((enumeration.generic_params[0]).identity())]
            || continue_variant.payload
                != [Ty::parameter((enumeration.generic_params[1]).identity())]
        {
            self.propagation_bound_error(site, &ty, "checked ControlFlow bindings".into());
            return Ty::error();
        }
        let fact = self
            .standard_propagation(&ty, &target, &output, &residual, env)
            .unwrap_or_else(|| ResolvedPropagation {
                route: Propagation::Protocol(Box::new([branch, from_residual])),
                return_type: target.clone(),
                failure_variant: break_variant.id.clone(),
                success_variant: continue_variant.id.clone(),
            });
        self.type_table.insert_propagation(site, fact);
        let returned = self.propagation_return_context(&target, &output_id);
        if let Some(returns) = self.closure_returns.last_mut() {
            returns.push(ClosureReturn {
                ty: returned,
                span: self.lowered.module.expr_span(site),
                reported: None,
            });
        }
        output
    }

    // The validated Core declarations fix success at ordinal zero. A custom
    // target accepting a Core residual still needs its selected protocol calls.
    fn standard_propagation(
        &self,
        receiver: &Ty,
        target: &Ty,
        output: &Ty,
        residual: &Ty,
        env: &BodyTypeEnv,
    ) -> Option<ResolvedPropagation> {
        let (TyKind::Enum(input), TyKind::Enum(result), TyKind::Enum(rest)) =
            (receiver.kind(), target.kind(), residual.kind())
        else {
            return None;
        };
        if input.declaration != result.declaration
            || input.declaration != rest.declaration
            || input.arguments.first()? != output
            || !rest.arguments.first()?.is_never()
            || [input, result, rest]
                .iter()
                .any(|ty| !ty.associated_types.is_empty())
        {
            return None;
        }
        let route = match (
            input.arguments.as_slice(),
            result.arguments.as_slice(),
            rest.arguments.as_slice(),
        ) {
            ([_], [_], [_]) if input.declaration == binding::option_declaration() => {
                if receiver == target {
                    Propagation::ReturnInput
                } else {
                    Propagation::MakeNone
                }
            }
            ([_, source], [_, error], [_, residual_error])
                if input.declaration == binding::result_declaration()
                    && source == residual_error =>
            {
                if receiver == target {
                    Propagation::ReturnInput
                } else if source == error {
                    Propagation::MakeErr { conversion: None }
                } else {
                    let mut requested = self.aggregates.language_trait(Protocol::From)?;
                    requested.arguments.push(source.clone());
                    let (interface, _) = self.select_operator(error, requested, env)?;
                    let call = self.propagation_call(error, &interface, "from")?;
                    let signature = call.signature.as_ref()?;
                    if signature.params.as_slice() != slice::from_ref(source)
                        || &signature.return_type != error
                    {
                        return None;
                    }
                    Propagation::MakeErr {
                        conversion: Some(Box::new(call)),
                    }
                }
            }
            _ => return None,
        };
        let [success, failure] = self
            .queries()
            .enum_signature(&input.declaration)?
            .variants
            .as_slice()
        else {
            return None;
        };
        Some(ResolvedPropagation {
            route,
            return_type: target.clone(),
            success_variant: success.id.clone(),
            failure_variant: failure.id.clone(),
        })
    }

    fn propagation_bound_error(&mut self, site: ExprId, ty: &Ty, trait_name: String) {
        self.diagnostics.push(
            Diagnostic::error(DiagnosticKind::GenericBoundNotSatisfied {
                type_name: self.declarations.display_type(ty),
                trait_name,
            })
            .with_span(self.lowered.module.expr_span(site)),
        );
    }

    fn defer_residual_conversions(&mut self, receiver: &Ty, interface: &NominalTy) {
        if !self.mode.is_solving() {
            return;
        }
        let mut candidates = Vec::new();
        for implementation in self
            .aggregates
            .implementations()
            .filter(|implementation| implementation.trait_type.declaration == interface.declaration)
            .take(4096)
        {
            if self.interrupted() {
                return;
            }
            let mut substitution = TypeSubstitution::default();
            for (pattern, actual) in [
                (&implementation.for_type, receiver),
                (
                    &Ty::interface(implementation.trait_type.clone()),
                    &Ty::interface(interface.clone()),
                ),
            ] {
                if generic_match::infer(
                    pattern,
                    actual,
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
            if !implementation
                .for_type
                .substitute(&substitution)
                .conflicts_with(receiver)
                && !Ty::interface(implementation.trait_type.substitute(&substitution))
                    .conflicts_with(&Ty::interface(interface.clone()))
            {
                candidates.push((implementation, substitution));
            }
        }
        let [(implementation, substitution)] = candidates.as_slice() else {
            return;
        };
        for (target, constraints) in &implementation.bounds {
            for constraint in constraints {
                let bound = constraint;
                if Protocol::from_definition(&bound.declaration) == Some(Protocol::From)
                    && let [input] = bound.arguments.as_slice()
                {
                    let source = input.substitute(substitution);
                    let target = target.substitute(substitution);
                    self.propagation_defaults
                        .push((source.clone(), target.clone()));
                    self.propagation_defaults.push((target, source));
                }
            }
        }
    }

    fn propagation_call(
        &self,
        receiver: &Ty,
        interface: &NominalTy,
        name: &str,
    ) -> Option<ResolvedCall> {
        let contract = self.queries().trait_signature(&interface.declaration)?;
        let method = contract.methods.iter().find(|method| method.name == name)?;
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        substitution.insert_receiver(contract.id.clone(), receiver.clone());
        let resolve = |ty: &Ty| {
            self.normalize_header(
                &ty.substitute(&substitution)
                    .with_associated_types(interface, receiver),
            )
        };
        Some(ResolvedCall {
            target: CallTarget::TraitMethod {
                method: method.id.clone(),
                interface: interface.clone(),
            },
            receiver: None,
            type_arguments: vec![],
            signature: Some(AppliedCallSignature {
                params: method
                    .params
                    .iter()
                    .map(|param| resolve(&param.ty))
                    .collect(),
                return_type: resolve(&method.return_type),
            }),
        })
    }

    fn propagation_return_context(&self, receiver: &Ty, output: &DefinitionId) -> Ty {
        let candidates: Vec<_> = self
            .aggregates
            .implementations()
            .filter(|implementation| {
                Protocol::from_definition(&implementation.trait_type.declaration)
                    == Some(Protocol::Try)
            })
            .take(4096)
            .filter_map(|implementation| {
                self.cancel.check().ok()?;
                let mut substitution = TypeSubstitution::default();
                generic_match::infer(
                    &implementation.for_type,
                    receiver,
                    &implementation.generic_params,
                    &mut substitution,
                    self.cancel,
                    None,
                )
                .ok()?;
                if implementation
                    .for_type
                    .substitute(&substitution)
                    .conflicts_with(receiver)
                {
                    return None;
                }
                if let Some(TyKind::Parameter(parameter)) =
                    (implementation.trait_type.associated_types.get(output)).map(Ty::kind)
                {
                    substitution.insert(parameter.clone(), Ty::unknown());
                }
                Some(implementation.for_type.substitute(&substitution))
            })
            .collect();
        if let [context] = candidates.as_slice() {
            context.clone()
        } else {
            receiver.clone()
        }
    }
}
