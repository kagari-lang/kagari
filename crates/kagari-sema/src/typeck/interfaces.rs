//! Admit applied dynamic trait values through the same catalog for every declaration source.

use crate::{
    DiagnosticBuffer,
    aggregates::{CatalogView, implementations::ImplementationSearchError},
    declarations::Declarations,
    typeck::GenericBounds,
    types::{TyExt, TypeSubstitution},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{NominalTy, Ty, TyKind};

pub(super) fn validate_type(
    ty: &Ty,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        if cancel.check().is_err() {
            return;
        }
        match ty.kind() {
            TyKind::Trait(instance) => {
                match catalog.interface_incompatibility(instance, cancel) {
                    Ok(Some(reason)) => diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidInterfaceType {
                            trait_name: declarations.display_type(ty),
                            reason,
                        })
                        .with_span(span),
                    ),
                    Ok(None) => {}
                    Err(ImplementationSearchError::Cancelled) => return,
                    Err(ImplementationSearchError::LimitExceeded) => diagnostics.push(
                        Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                            resource: "interface compatibility",
                            limit: 4096,
                        })
                        .with_span(span),
                    ),
                }
                pending.extend(&instance.arguments);
                pending.extend(instance.associated_types.values());
            }
            TyKind::NativeObject(instance) | TyKind::Struct(instance) | TyKind::Enum(instance) => {
                pending.extend(&instance.arguments);
                pending.extend(instance.associated_types.values());
            }
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),

            _ => {}
        }
    }
}

impl CatalogView<'_> {
    /// Explain why an applied trait cannot erase its receiver, or admit its whole surface.
    ///
    /// Static trait references remain legal. This checks all methods, constraints,
    /// associated outputs and parents; cancellation or bounded traversal errors propagate.
    pub fn interface_incompatibility(
        &self,

        instance: &NominalTy,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, ImplementationSearchError> {
        let receiver = Ty::interface(instance.clone());
        let erased = self.trait_closure(instance, &receiver, cancel)?;
        let preserved = self.trait_closure(
            instance,
            &Ty::self_type(instance.declaration.clone()),
            cancel,
        )?;
        if erased != preserved {
            return Ok(Some(
                "supertrait arguments cannot depend on erased Self".into(),
            ));
        }
        for parent in self.interface_closure(instance, &receiver, cancel)? {
            let Some(contract) = self.trait_(&parent.declaration) else {
                continue;
            };
            let owner = &contract.declaration.name;
            let reason = if !contract.associated_consts.is_empty() {
                Some("associated constants only support static dispatch")
            } else if !contract.associated_type_parameters.is_empty() {
                Some("generic associated types only support static dispatch")
            } else if contract
                .associated_types
                .keys()
                .any(|member| !parent.associated_types.contains_key(member))
            {
                Some("interface values require bindings for all associated types")
            } else {
                None
            };
            if let Some(reason) = reason {
                return Ok(Some(format!("trait `{owner}`: {reason}")));
            }
            let substitution: TypeSubstitution = contract
                .generic_params
                .iter()
                .cloned()
                .zip(parent.arguments.iter().cloned())
                .collect();
            let self_type = Ty::self_type(parent.declaration.clone());
            let apply = |ty: &Ty| {
                ty.substitute(&substitution)
                    .with_associated_types(&parent, &self_type)
            };
            if bounds_depend_on_self(&contract.bounds, &parent, &apply) {
                return Ok(Some(format!(
                    "trait `{owner}` has a constraint depending on erased Self"
                )));
            }
            for (member, constraints) in &contract.associated_types {
                let bound = [(parent.associated_types[member].clone(), constraints.clone())]
                    .into_iter()
                    .collect();
                if bounds_depend_on_self(&bound, &parent, &apply) {
                    return Ok(Some(format!(
                        "trait `{owner}` has an associated type constraint depending on erased Self"
                    )));
                }
            }
            for method in &contract.methods {
                cancel
                    .check()
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
                // Sema's method binder list includes the declaring trait's parameters.
                if method
                    .generic_params
                    .iter()
                    .any(|parameter| parameter.owner.authored() != Some(&contract.id))
                {
                    return Ok(Some(format!(
                        "method `{owner}.{}` has method-local type parameters and only supports static dispatch",
                        method.name
                    )));
                }
                if !method
                    .params
                    .first()
                    .is_some_and(|param| param.name == "self" && param.ty == self_type)
                    || apply(&method.return_type).contains_self_type()
                    || method
                        .params
                        .iter()
                        .skip(1)
                        .any(|param| apply(&param.ty).contains_self_type())
                {
                    return Ok(Some(format!(
                        "method `{}` is not interface-compatible",
                        method.name
                    )));
                }
                if bounds_depend_on_self(&method.bounds, &parent, &apply) {
                    return Ok(Some(format!(
                        "method `{owner}.{}` has a call constraint depending on erased Self",
                        method.name
                    )));
                }
            }
        }
        Ok(None)
    }
}

fn bounds_depend_on_self(
    bounds: &GenericBounds,
    interface: &NominalTy,
    apply: &impl Fn(&Ty) -> Ty,
) -> bool {
    bounds.iter().any(|(subject, constraints)| {
        let subject = apply(subject);
        constraints.iter().any(|constraint| {
            let required = apply(&Ty::interface(constraint.clone()));
            // Membership in this interface is already carried by the receiver.
            if subject == Ty::self_type(interface.declaration.clone())
                && matches!((required).kind(), TyKind::Trait(required) if interface.satisfies(required))
            {
                return false;
            }
            subject.contains_self_type() || required.contains_self_type()
        })
    })
}
