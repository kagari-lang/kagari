//! Validate inheritance after every module's declaration contracts are available.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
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
use kagari_hir::{
    collections::HashMap,
    hir::item::{Item, Module, behavior::TraitDef},
    lower::LoweredModule,
};
use kagari_types::ty::{NominalTy, Ty, TyKind};

use {
    kagari_base::cancellation::{CancellationToken, Cancelled},
    kagari_source::diagnostic::{Diagnostic, DiagnosticKind},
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
    let mut sites = HashMap::default();
    for item in &lowered.module.headers.impls {
        cancel.check()?;
        if let Some(id) = declarations.impl_identity(item.id) {
            sites.insert(id, lowered.module.item_site(Item::Impl(item.id)).full);
        }
    }
    for implementation in catalog.implementations_in(identity) {
        let span = sites.get(&implementation.id).copied().unwrap_or_default();
        cancel.check()?;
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
        for parent in parents.into_iter().skip(1) {
            // A blanket impl can prove the parent from its bounds without selecting a body.
            let available = matches!(
                catalog.proves_requirement(&parent, &implementation.for_type, search),
                Ok(true)
            );
            if !available {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                        trait_name: implementation
                            .trait_type
                            .declaration
                            .name()
                            .expect("named declaration")
                            .to_owned(),
                        type_name: declarations.display_type(&implementation.for_type),
                        reason: format!(
                            "required supertrait `{}` is not implemented under these bounds",
                            declarations.display_type(&Ty::interface(parent))
                        ),
                    })
                    .with_span(span),
                );
            }
        }
    }
    cancel.check()
}
