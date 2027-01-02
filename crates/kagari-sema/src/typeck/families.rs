//! Check type-family contracts under their own declaration-owned binders.

use super::{applications, trait_solver::BoundScope};
use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
        },
    },
    declarations::Declarations,
    types::NominalTyExt,
};
use kagari_hir::{hir::item::Item, lower::LoweredModule};
use kagari_types::ty::NominalTy;

use {
    kagari_base::cancellation::CancellationToken,
    kagari_source::diagnostic::{Diagnostic, DiagnosticKind},
};

pub(super) fn validate(
    lowered: &LoweredModule,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    for item in &lowered.module.headers.impls {
        if cancel.check().is_err() {
            return;
        }
        let Some(implementation) = declarations
            .impl_identity(item.id)
            .and_then(|id| catalog.implementation_signature(id))
        else {
            continue;
        };
        let Some(contract) = catalog.trait_(&implementation.trait_type.declaration) else {
            continue;
        };
        for (member, family) in &implementation.associated_type_families {
            let Some(inputs) = contract.associated_type_parameters.get(member) else {
                continue;
            };
            let (substitution, required) = inputs.instantiate(
                &implementation.trait_type,
                &implementation.for_type,
                &family.inputs.parameters,
            );
            let normalize_bound = |bound: &NominalTy| bound.substitute(&substitution);
            if family.inputs.bounds.iter().any(|(target, provided)| {
                required
                    .get(target)
                    .is_none_or(|required| provided.iter().any(|bound| !required.contains(bound)))
            }) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                        name: member.name().expect("named declaration").to_owned(),
                        reason:
                            "generic associated type implementation strengthens the trait input bounds"
                                .into(),
                    })
                    .with_span(lowered.module.item_site(Item::Impl(item.id)).full),
                );
            }
            let mut available = implementation.bounds.clone();
            for (target, bounds) in required {
                let entry = available.entry(target).or_default();
                for bound in bounds {
                    if !entry.contains(&bound) {
                        entry.push(bound);
                    }
                }
            }
            let span = lowered.module.item_site(Item::Impl(item.id)).full;
            let scope = match BoundScope::prepare(catalog, &available, cancel, span, diagnostics) {
                Ok(Some(scope)) => scope,
                Ok(None) => continue,
                Err(_) => return,
            };
            let available = scope.assumptions();
            applications::validate_in_scope(
                applications::ApplicationContext {
                    declarations: Some(declarations),
                    catalog,
                    receiver: None,
                },
                &family.value,
                &scope,
                span,
                diagnostics,
                cancel,
            );
            let search = ImplementationSearchContext {
                assumptions: available,
                limits: ImplementationSearchLimits::PROOF,
                cancel,
            };
            let output = match catalog.normalize_application(&family.value, search) {
                Ok(output) => output,
                Err(ImplementationSearchError::Cancelled) => return,
                Err(ImplementationSearchError::LimitExceeded) => {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                            resource: "associated type family normalization",
                            limit: ImplementationSearchLimits::PROOF.max_checks,
                        })
                        .with_span(span),
                    );
                    continue;
                }
            };
            if output.is_unresolved() {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                        name: member.name().expect("named declaration").to_owned(),
                        reason: "generic associated type recursively depends on itself".into(),
                    })
                    .with_span(lowered.module.item_site(Item::Impl(item.id)).full),
                );
            }
            for required in contract.associated_types.get(member).into_iter().flatten() {
                let satisfies =
                    match catalog.proves_requirement(&normalize_bound(required), &output, search) {
                        Ok(satisfies) => satisfies,
                        Err(ImplementationSearchError::Cancelled) => return,
                        Err(ImplementationSearchError::LimitExceeded) => {
                            diagnostics.push(
                                Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                                    resource: "associated type output bound",
                                    limit: ImplementationSearchLimits::PROOF.max_checks,
                                })
                                .with_span(span),
                            );
                            continue;
                        }
                    };
                if !satisfies {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                            name: member.name().expect("named declaration").to_owned(),
                            reason:
                                "generic associated type output does not satisfy its declared bound"
                                    .into(),
                        })
                        .with_span(lowered.module.item_site(Item::Impl(item.id)).full),
                    );
                }
            }
        }
    }
}
