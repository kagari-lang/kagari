//! The checked body owns semantic equality. A declaration's type tree and
//! the applications written in it remain intact for validation and export.

use super::BodyChecker;
use crate::{
    aggregates::implementations::{
        ImplementationSearchError, ImplementationSearchLimits, search::BoundCheck,
    },
    typeck::{
        applications, generic_match, interfaces,
        ty::{display_type, needs_type_diagnostic, resolve_type_in},
    },
    types::{NamedGenericParam, TyExt, TypeSubstitution, recovery_shape},
};
use kagari_hir::hir::ids::{ExprId, TypeRefId};
use kagari_source::diagnostic::DiagnosticKind;
use kagari_types::ty::Ty;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Relation {
    Equal,
    Distinct,
    Deferred,
    Recovery,
}

impl BodyChecker<'_> {
    /// A failed lookup cannot make another candidate applicable. The
    /// checker reports the failure even if its caller continues recovery.
    pub(super) fn checked_query<T>(
        &self,
        result: Result<T, ImplementationSearchError>,
    ) -> Result<T, ImplementationSearchError> {
        result.inspect_err(|error| self.query_error.set(Some(*error)))
    }

    pub(super) fn infer_substitution(
        &self,
        expected: &Ty,
        actual: &Ty,
        parameters: &[NamedGenericParam],
        substitution: &mut TypeSubstitution,
    ) -> Result<(), ImplementationSearchError> {
        self.checked_query(generic_match::infer(
            expected,
            actual,
            parameters,
            substitution,
            self.cancel,
            Some(generic_match::Context {
                aggregates: self.aggregates,
                assumptions: self.scope.assumptions(),
            }),
        ))
    }

    /// Keep the full source application until its obligations have been
    /// checked. A static qualifier can name a trait that has no value view.
    pub(super) fn applied_type(&mut self, reference: TypeRefId, receiver: Option<&Ty>) -> Ty {
        let module = &self.lowered.module;
        let written = resolve_type_in(
            module,
            reference,
            self.context,
            self.type_table,
            self.cancel,
        );
        self.validate_application(reference, &written, receiver);
        self.semantic_type(&written)
    }

    pub(super) fn validate_application(
        &mut self,
        reference: TypeRefId,
        written: &Ty,
        receiver: Option<&Ty>,
    ) {
        let span = self.lowered.module.type_ref_span(reference);
        if !self.mode.is_solving() && !self.stop_requested() {
            applications::validate_reporting(
                applications::ApplicationContext {
                    declarations: Some(self.declarations),
                    catalog: self.aggregates,
                    receiver,
                },
                written,
                &self.scope,
                span,
                self.diagnostics,
                self.cancel,
                &mut |ty, subject, bound| self.bound_reports.written(reference, ty, subject, bound),
            );
        }
    }

    /// Resolve a written type before projecting away any of its obligations.
    /// Inference retries the original type reference with the same binders.
    pub(super) fn annotation(&mut self, reference: TypeRefId) -> Ty {
        self.annotation_with_binding(reference, None)
    }

    pub(super) fn annotation_with_binding(
        &mut self,
        reference: TypeRefId,
        constructor: Option<ExprId>,
    ) -> Ty {
        self.prepare_annotation_holes(reference);
        let module = &self.lowered.module;
        let span = module.type_ref_span(reference);
        let resolved = self.applied_type(reference, None);
        if let Some(site) = constructor {
            self.forward_annotation(reference, site);
            // Keep the written recovery fact sealed, but let the constructor
            // report the original unsolved `_` once, with its binder name.
            if resolved.has_error() && self.type_table.inference_holes.contains_key(&reference) {
                return self.inference.annotation_hole(reference);
            }
        }
        if !self.mode.is_solving() && !self.stop_requested() {
            if needs_type_diagnostic(&resolved) {
                self.diagnostics.push(self.context.unknown_type(
                    module,
                    reference,
                    DiagnosticKind::UnknownTypeAnnotation {
                        type_name: display_type(module, reference),
                    },
                    self.cancel,
                ));
            } else if !resolved.is_unresolved() {
                interfaces::validate_type(
                    &resolved,
                    self.declarations,
                    self.aggregates,
                    span,
                    self.diagnostics,
                    self.cancel,
                );
            }
        }
        resolved
    }

    /// Resolve variable bindings before asking the projection solver. A
    /// deferred projection is revisited whenever inference advances. No
    /// variable is inferred by inverting a projection's result.
    pub(super) fn semantic_type(&self, ty: &Ty) -> Ty {
        let resolved;
        let ty = if ty.has_infer() && self.mode.uses_inference() {
            resolved = self.inference.deep_resolve(ty);
            &resolved
        } else {
            ty
        };
        if !ty.contains_projection() {
            return ty.clone();
        }
        self.checked_query(self.trait_solver.normalize(
            ty,
            BoundCheck::VerifyBounds,
            Some(&self.scope),
            ImplementationSearchLimits::PROOF,
        ))
        .unwrap_or_else(|_| Ty::error())
    }

    /// Diagnostics tolerate recovery and defer a decision on unsolved
    /// variables. Callers requiring positive evidence must request Equal.
    pub(super) fn conflicts(&self, left: &Ty, right: &Ty) -> bool {
        self.relation(left, right) == Relation::Distinct
    }

    pub(super) fn relation(&self, left: &Ty, right: &Ty) -> Relation {
        let left = self.semantic_type(left);
        let right = self.semantic_type(right);
        if !left.is_unresolved() && !right.is_unresolved() {
            return if left == right {
                Relation::Equal
            } else {
                Relation::Distinct
            };
        }
        // Candidate filtering during inference must use the original inputs.
        let conflict = if self.mode.is_solving() {
            left.conflicts_with(&right)
        } else {
            recovery_shape(&left).conflicts_with(&recovery_shape(&right))
        };
        if conflict {
            // Recovery in one component does not hide a different sibling.
            Relation::Distinct
        } else if left.has_error() || right.has_error() {
            Relation::Recovery
        } else {
            Relation::Deferred
        }
    }
}
