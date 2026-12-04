//! Validate inheritance after every module's declaration contracts are available.

use crate::{
    DiagnosticBuffer,
    aggregates::{AggregateCatalog, implementations::ImplementationSearchLimits},
    declarations::Declarations,
    hir::item::{Module, behavior::TraitDef},
    lower::LoweredModule,
    typeck::{
        applications,
        state::TypeCheckState,
        ty::{self, TypeContext},
    },
    types::{NominalType, TypeId},
};

use {
    kagari_common::cancellation::CancellationToken,
    kagari_source::diagnostic::{Diagnostic, DiagnosticKind},
};

pub(crate) fn trait_supertrait_surface(
    module: &Module,
    item: &TraitDef,
    declarations: &Declarations,
    cancel: &CancellationToken,
) -> Vec<NominalType> {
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
            ) {
                TypeId::Trait(parent) => Some(parent),
                _ => None,
            }
        })
        .collect()
}

pub(crate) fn validate(
    lowered: &LoweredModule,
    declarations: &Declarations,
    catalog: &AggregateCatalog,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    let identity = lowered.source.module_identity();
    for contract in catalog
        .traits()
        .filter(|contract| contract.id.module() == identity)
    {
        let applied = NominalType {
            declaration: contract.id.clone(),
            arguments: contract
                .generic_params
                .iter()
                .cloned()
                .map(TypeId::Generic)
                .collect(),
            associated_types: Default::default(),
        };
        let receiver = TypeId::SelfType(contract.id.clone());
        let mut assumptions = contract.bounds.clone();
        assumptions
            .entry(receiver.clone())
            .or_default()
            .push(applied.clone());
        if let Ok(assumptions) = catalog.expanded_bounds(&assumptions, cancel) {
            for parent in &contract.supertraits {
                applications::validate(
                    applications::ApplicationContext {
                        catalog,
                        receiver: None,
                    },
                    &TypeId::Trait(parent.clone()),
                    &assumptions,
                    contract.declaration.diagnostic_span(),
                    diagnostics,
                    cancel,
                );
            }
        }
        if catalog
            .trait_closure(&applied, &TypeId::SelfType(contract.id.clone()), cancel)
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
    for implementation in catalog
        .implementations()
        .filter(|item| item.id.module() == identity)
    {
        if let Some(reason) = catalog.standard_override_error(implementation) {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: implementation
                        .trait_type
                        .declaration
                        .name()
                        .expect("named declaration")
                        .to_owned(),
                    type_name: implementation.for_type.display_name(),
                    reason: reason.into(),
                })
                .with_span(
                    lowered
                        .module
                        .impls
                        .iter()
                        .find(|item| {
                            declarations.impl_identity(item.id) == Some(&implementation.id)
                        })
                        .map(|item| {
                            lowered.module.impls[item.id.index()]
                                .origin
                                .diagnostic_span()
                        })
                        .unwrap_or_default(),
                ),
            );
        }
        let Ok(parents) =
            catalog.trait_closure(&implementation.trait_type, &implementation.for_type, cancel)
        else {
            continue;
        };
        let Ok(bounds) = catalog.expanded_bounds(&implementation.bounds, cancel) else {
            continue;
        };
        for parent in parents.into_iter().skip(1) {
            let available =
                catalog.intrinsic_implementation(&parent, &implementation.for_type, &bounds)
                    || matches!(
                        catalog.concrete_interface_implementation(
                            &parent,
                            &implementation.for_type,
                            &bounds,
                            ImplementationSearchLimits {
                                max_checks: 100_000,
                                max_depth: 64
                            },
                            cancel
                        ),
                        Ok(Some(_))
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
                        type_name: implementation.for_type.display_name(),
                        reason: format!(
                            "required supertrait `{}` is not implemented under these bounds",
                            TypeId::Trait(parent).display_name()
                        ),
                    })
                    .with_span(
                        lowered
                            .module
                            .impls
                            .iter()
                            .find(|item| {
                                declarations.impl_identity(item.id) == Some(&implementation.id)
                            })
                            .map(|item| {
                                lowered.module.impls[item.id.index()]
                                    .origin
                                    .diagnostic_span()
                            })
                            .unwrap_or_default(),
                    ),
                );
            }
        }
    }
}
