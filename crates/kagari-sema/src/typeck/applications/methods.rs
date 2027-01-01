//! Compare the applied declaration with a method under its own binders.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
        },
        traits::MethodSignature,
    },
    semantic::signatures::TypedFunction,
    typeck::{GenericBounds, trait_solver::BoundScope},
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::collections::HashSet;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::Ty;

/// Receiver, owner substitution and diagnostic site used to compare one implementation method.
pub(super) struct MethodComparison<'a> {
    pub trait_name: &'a str,
    pub method_name: &'a str,
    pub trait_bounds: &'a GenericBounds,
    pub impl_bounds: &'a GenericBounds,
    pub trait_generic_count: usize,
    pub impl_generic_count: usize,
    pub receiver: &'a Ty,
    pub trait_owner: &'a DefinitionId,
    pub trait_arguments: &'a [Ty],
    pub cancel: &'a CancellationToken,
    pub catalog: &'a CatalogView<'a>,
    pub span: Span,
}

pub(super) fn compare(
    expected: &MethodSignature,
    actual: &TypedFunction,
    comparison: &MethodComparison<'_>,
    diagnostics: &mut DiagnosticBuffer,
) {
    if let Err(ImplementationSearchError::LimitExceeded) =
        compare_checked(expected, actual, comparison, diagnostics)
    {
        diagnostics.push(
            Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                resource: "method contract normalization",
                limit: ImplementationSearchLimits::PROOF.max_checks,
            })
            .with_span(comparison.span),
        );
    }
}

fn compare_checked(
    expected: &MethodSignature,
    actual: &TypedFunction,
    comparison: &MethodComparison<'_>,
    diagnostics: &mut DiagnosticBuffer,
) -> Result<(), ImplementationSearchError> {
    let mismatch = |reason: String| {
        Diagnostic::error(DiagnosticKind::TraitMethodMismatch {
            trait_name: comparison.trait_name.to_string(),
            method_name: comparison.method_name.to_string(),
            reason,
        })
        .with_span(comparison.span)
    };
    if expected.params.len() != actual.params.len() {
        diagnostics.push(mismatch("parameter count differs".into()));
        return Ok(());
    }
    let expected_method_params = expected
        .generic_params
        .iter()
        .skip(comparison.trait_generic_count)
        .collect::<Vec<_>>();
    let actual_method_params = actual
        .generic_params
        .iter()
        .skip(comparison.impl_generic_count)
        .collect::<Vec<_>>();
    if expected_method_params.len() != actual_method_params.len() {
        diagnostics.push(mismatch("generic parameter count differs".into()));
        return Ok(());
    }
    let mut substitution: TypeSubstitution = expected
        .generic_params
        .iter()
        .take(comparison.trait_generic_count)
        .cloned()
        .zip(comparison.trait_arguments.iter().cloned())
        .chain(
            expected_method_params
                .into_iter()
                .zip(actual_method_params)
                .map(|(expected, actual)| (expected.clone(), actual.as_type())),
        )
        .collect();
    substitution.insert_receiver(comparison.trait_owner.clone(), comparison.receiver.clone());
    // The caller knows only the trait contract and the enclosing impl's
    // applicability. A method cannot justify a narrower signature by
    // assuming its own proposed equalities.
    let mut authorized = comparison.impl_bounds.clone();
    for (subject, constraints) in &expected.bounds {
        authorized
            .entry(subject.substitute(&substitution))
            .or_default()
            .extend(
                constraints
                    .iter()
                    .map(|bound| bound.substitute(&substitution)),
            );
    }
    let Ok(Some(scope)) = BoundScope::prepare(
        comparison.catalog,
        &authorized,
        comparison.cancel,
        comparison.span,
        diagnostics,
    ) else {
        return Ok(());
    };
    let search = ImplementationSearchContext {
        assumptions: scope.assumptions(),
        limits: ImplementationSearchLimits::PROOF,
        cancel: comparison.cancel,
    };
    let normalize = |ty: Ty| comparison.catalog.normalize_application(&ty, search);
    let display = |ty: &Ty| {
        ty.display_with(&|binder| {
            actual
                .generic_params
                .iter()
                .chain(&expected.generic_params)
                .find_map(|param| (&param.identity == binder).then_some(param.name.as_str()))
        })
    };
    // Method contracts exclude the enclosing trait/impl's applicability bounds.
    // Substitute both halves of each remaining predicate, including constraints
    // on Self or on an applied type rather than just method-owned binders.
    let method_bounds =
        |bounds: &GenericBounds, inherited: &GenericBounds, subst: &TypeSubstitution| {
            let mut predicates = HashSet::default();
            for (subject, constraints) in bounds {
                for constraint in constraints {
                    if !inherited
                        .get(subject)
                        .is_some_and(|outer| outer.contains(constraint))
                    {
                        predicates.insert((
                            normalize(subject.substitute(subst))?,
                            normalize(Ty::interface(constraint.substitute(subst)))?,
                        ));
                    }
                }
            }
            Ok::<_, ImplementationSearchError>(predicates)
        };
    if method_bounds(&expected.bounds, comparison.trait_bounds, &substitution)?
        != method_bounds(
            &actual.bounds,
            comparison.impl_bounds,
            &TypeSubstitution::default(),
        )?
    {
        diagnostics.push(mismatch("generic bound differs".into()));
        return Ok(());
    }
    for (index, actual_param) in actual.params.iter().enumerate() {
        let param = &expected.params[index];
        let name = param.name.as_str();
        if index == 0 && (name == "self") != (actual_param.name == "self") {
            diagnostics.push(mismatch("receiver parameter differs".into()));
        }
        if param.writeability != actual_param.writeability {
            diagnostics.push(mismatch(format!("parameter `{name}` mutability differs")));
        }
        let expected_ty = normalize(
            param
                .ty
                .with_self(comparison.trait_owner, comparison.receiver)
                .substitute(&substitution),
        )?;
        if expected_ty != normalize(actual_param.ty.clone())? {
            diagnostics.push(mismatch(format!(
                "parameter `{name}` expected `{}`, found `{}`",
                display(&expected_ty),
                display(&actual_param.ty)
            )));
        }
    }

    let expected_return = normalize(
        expected
            .return_type
            .with_self(comparison.trait_owner, comparison.receiver)
            .substitute(&substitution),
    )?;
    if expected_return != normalize(actual.return_type.clone())? {
        diagnostics.push(mismatch(format!(
            "return type expected `{}`, found `{}`",
            display(&expected_return),
            display(&actual.return_type)
        )));
    }
    Ok(())
}
