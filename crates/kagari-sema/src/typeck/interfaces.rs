//! Admit applied dynamic trait values through the same catalog for every declaration source.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchError, ImplementationSearchLimits},
    },
    declarations::Declarations,
    typeck::GenericBounds,
    types::{TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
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
                            limit: ImplementationSearchLimits::PROOF.max_checks,
                        })
                        .with_span(span),
                    ),
                }
                pending.extend(&instance.arguments);
                pending.extend(instance.associated_types.values());
            }
            TyKind::NativeObject(instance)
            | TyKind::Struct(instance)
            | TyKind::ValueStruct(instance)
            | TyKind::Enum(instance) => {
                pending.extend(&instance.arguments);
                pending.extend(instance.associated_types.values());
            }
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            TyKind::Array(item) => pending.push(item),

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
        for parent in erased {
            let Some(contract) = self.trait_(&parent.declaration) else {
                continue;
            };
            let owner = &contract.declaration.name;
            let reason = if !contract.associated_consts.is_empty() {
                Some("associated constants only support static dispatch")
            } else if !contract.associated_type_parameters.is_empty() {
                Some("generic associated types only support static dispatch")
            } else if let Some(missing) = contract
                .associated_types
                .keys()
                .find(|member| !parent.associated_types.contains_key(*member))
            {
                let name = missing.name().unwrap_or("<unknown>");
                return Ok(Some(format!(
                    "trait `{owner}`: interface values require bindings for all associated types, missing `{name}`. Bind `{name}` explicitly or use a generic bound"
                )));
            } else if parent.associated_types.len() != contract.associated_types.len() {
                Some("interface values cannot bind undeclared associated types")
            } else {
                None
            };
            if let Some(reason) = reason {
                return Ok(Some(format!("trait `{owner}`: {reason}")));
            }
            // Mark the contract's receiver before installing caller type arguments.
            // A caller's `Self` can occur in those arguments even for the same trait.
            // A module root cannot own an authored `Self` type.
            let erased_self = Ty::self_type(
                DefinitionId::root(parent.declaration.module().clone())
                    .map_err(|_| ImplementationSearchError::LimitExceeded)?,
            );
            let mut substitution: TypeSubstitution = contract
                .generic_params
                .iter()
                .cloned()
                .zip(parent.arguments.iter().cloned())
                .collect();
            let self_type = Ty::self_type(parent.declaration.clone());
            substitution.insert_receiver(parent.declaration.clone(), erased_self.clone());
            let apply = |ty: &Ty| {
                ty.substitute(&substitution)
                    .with_associated_types(&parent, &erased_self)
            };
            if bounds_depend_on_self(&contract.bounds, &parent, &erased_self, &apply) {
                return Ok(Some(format!(
                    "trait `{owner}` has a constraint depending on erased Self"
                )));
            }
            for (member, constraints) in &contract.associated_types {
                if bound_depends_on_self(
                    &parent.associated_types[member],
                    constraints,
                    &parent,
                    &erased_self,
                    &apply,
                ) {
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
                    || contains_receiver(&apply(&method.return_type), &erased_self)
                    || method
                        .params
                        .iter()
                        .skip(1)
                        .any(|param| contains_receiver(&apply(&param.ty), &erased_self))
                {
                    return Ok(Some(format!(
                        "method `{}` is not interface-compatible",
                        method.name
                    )));
                }
                if bounds_depend_on_self(&method.bounds, &parent, &erased_self, &apply) {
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
    erased_self: &Ty,
    apply: &impl Fn(&Ty) -> Ty,
) -> bool {
    bounds.iter().any(|(subject, constraints)| {
        bound_depends_on_self(&apply(subject), constraints, interface, erased_self, apply)
    })
}

fn bound_depends_on_self(
    subject: &Ty,
    constraints: &[NominalTy],
    interface: &NominalTy,
    erased_self: &Ty,
    apply: &impl Fn(&Ty) -> Ty,
) -> bool {
    constraints.iter().any(|constraint| {
        let required = apply(&Ty::interface(constraint.clone()));
        // Membership in this interface is already carried by the receiver.
        if subject == erased_self
            && matches!(required.kind(), TyKind::Trait(required) if interface.satisfies(required))
        {
            return false;
        }
        contains_receiver(subject, erased_self) || contains_receiver(&required, erased_self)
    })
}

fn contains_receiver(ty: &Ty, erased_self: &Ty) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        if ty == erased_self {
            return true;
        }
        if ty.contains_self_type() {
            ty.for_each_child(|child| pending.push(child));
        }
    }
    false
}
