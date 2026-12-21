//! Validate inheritance after every module's declaration contracts are available.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        derived::visit_members,
        implementations::{
            ImplementationSearchContext, ImplementationSearchLimits, standard_override_error,
        },
    },
    declarations::Declarations,
    typeck::{
        applications,
        state::TypeCheckState,
        trait_solver::BoundScope,
        ty::{self, TypeContext},
    },
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    collections::HashMap,
    hir::item::{Item, Module, behavior::TraitDef},
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};

pub(crate) fn trait_supertrait_surface(
    module: &Module,
    item: &TraitDef,
    declarations: &Declarations,
    cancel: &CancellationToken,
) -> Vec<NominalTy> {
    let mut table = TypeCheckState::default();
    item.supertraits
        .iter()
        .filter_map(|reference| {
            match ty::resolve_type_in(
                module,
                reference.ty,
                TypeContext {
                    declarations,
                    generics: &item.generic_params,
                    self_type: Some(item.id),
                    implementation: None,
                },
                &mut table,
                cancel,
            )
            .into_kind()
            {
                TyKind::Trait(parent) => Some(parent),
                _ => None,
            }
        })
        .collect()
}

pub(crate) fn validate(
    lowered: &LoweredModule,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let identity = lowered.source.module_identity();
    for contract in catalog
        .traits()
        .filter(|contract| contract.id.module() == identity)
    {
        let applied = NominalTy {
            declaration: contract.id.clone(),
            arguments: contract
                .generic_params
                .iter()
                .map(|param| param.as_type())
                .collect(),
            associated_types: Default::default(),
        };
        let receiver = Ty::self_type(contract.id.clone());
        let mut assumptions = contract.bounds.clone();
        assumptions
            .entry(receiver.clone())
            .or_default()
            .push(applied.clone());
        if let Some(scope) = BoundScope::prepare(
            catalog,
            &assumptions,
            cancel,
            contract.declaration.diagnostic_span(),
            diagnostics,
        )? {
            for parent in &contract.supertraits {
                applications::validate_in_scope(
                    applications::ApplicationContext {
                        declarations: Some(declarations),
                        catalog,
                        receiver: None,
                    },
                    &Ty::interface(parent.clone()),
                    &scope,
                    contract.declaration.diagnostic_span(),
                    diagnostics,
                    cancel,
                );
            }
        }
        if catalog
            .trait_closure(&applied, &Ty::self_type(contract.id.clone()), cancel)
            .is_err()
            && cancel.check().is_ok()
        {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitReference {
                    trait_name: contract.declaration.name.clone(),
                    reason: "cyclic, unavailable or excessively deep supertrait graph",
                })
                .with_span(contract.declaration.diagnostic_span()),
            );
        }
    }
    for implementation in catalog.implementations_in(identity) {
        cancel.check()?;
        let request = declarations.derived_impl(&implementation.id);
        let span = if let Some(request) = request {
            request.site
        } else {
            let item = declarations
                .impl_target(&implementation.id)
                .expect("authored implementation in inventory");
            lowered.module.item_site(Item::Impl(item)).full
        };
        if let Some(reason) = standard_override_error(implementation) {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: implementation
                        .trait_type
                        .declaration
                        .name()
                        .expect("named declaration")
                        .to_owned(),
                    type_name: declarations.display_type(&implementation.for_type),
                    reason: reason.into(),
                })
                .with_span(span),
            );
        }
        let Ok(parents) =
            catalog.trait_closure(&implementation.trait_type, &implementation.for_type, cancel)
        else {
            continue;
        };
        let Some(scope) =
            BoundScope::prepare(catalog, &implementation.bounds, cancel, span, diagnostics)?
        else {
            continue;
        };
        let search = ImplementationSearchContext {
            assumptions: scope.assumptions(),
            limits: ImplementationSearchLimits {
                max_checks: 100_000,
                max_depth: 64,
            },
            cancel,
        };
        if let Some(request) = request {
            let mut proofs = HashMap::default();
            visit_members(
                catalog,
                &lowered.module,
                request,
                implementation,
                |ty, site, _| {
                    cancel.check()?;
                    if ty.is_unresolved() {
                        return Ok(());
                    }
                    let holds = proofs.entry(ty).or_insert_with_key(|ty| {
                        matches!(
                            catalog.proves_requirement(&implementation.trait_type, ty, search),
                            Ok(true)
                        )
                    });
                    if !*holds {
                        cancel.check()?;
                        diagnostics.push(
                            Diagnostic::error(DiagnosticKind::InvalidDerive {
                                reason: "member does not satisfy the requested protocol",
                            })
                            .with_span(site)
                            .with_related(request.site),
                        );
                    }
                    Ok(())
                },
            )?;
        }
        for parent in parents.into_iter().skip(1) {
            // A blanket impl can prove the parent from its bounds without selecting a body.
            let available = matches!(
                catalog.proves_requirement(&parent, &implementation.for_type, search),
                Ok(true)
            );
            if !available {
                let mut reason = format!(
                    "required supertrait `{}` is not implemented under these bounds",
                    declarations.display_type(&Ty::interface(parent))
                );
                if request.is_some_and(|request| request.protocol == Protocol::Eq) {
                    reason
                        .push_str(". Add `PartialEq` to the derive list or implement it manually");
                }
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                        trait_name: implementation
                            .trait_type
                            .declaration
                            .name()
                            .expect("named declaration")
                            .to_owned(),
                        type_name: declarations.display_type(&implementation.for_type),
                        reason,
                    })
                    .with_span(span),
                );
            }
        }
    }
    cancel.check()
}
