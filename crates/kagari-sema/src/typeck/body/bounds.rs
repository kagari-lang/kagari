//! Failed obligations follow specific value edges, never the whole expression
//! subtree. No successful check or solver round populates these tables.

use super::BodyChecker;
use crate::{
    callable::CallableSignature,
    resolver::resolved::ResolvedName,
    typeck::applications,
    types::{TyExt, TypeSubstitution},
};
use kagari_base::span::Span;
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        expr::{ExprKind, ExprList},
        ids::{ExprId, LocalId, PatternId, TypeRefId},
    },
};
use kagari_types::ty::{GenericParam, NominalTy, Ty, TyKind};

/// Only the application is instantiated. The subject and predicate identify
/// the obligation on its declaration, even if two slots have the same value.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Failure {
    application: Ty,
    parameter: Ty,
    constraint: NominalTy,
}

type Failures = HashSet<Failure>;

#[derive(Default)]
pub(super) struct BoundReports {
    written: HashMap<TypeRefId, Failures>,
    values: HashMap<ExprId, Failures>,
    locals: HashMap<LocalId, ExprId>,
}

/// Unsubstituted signature types paired with the expressions they describe.
pub(super) struct CallOrigin<'a> {
    pub(super) result: (ExprId, &'a Ty),
    pub(super) receiver: Option<(ExprId, &'a Ty)>,
}

impl BoundReports {
    pub(super) fn written(
        &mut self,
        reference: TypeRefId,
        ty: &Ty,
        parameter: &Ty,
        constraint: &NominalTy,
    ) -> bool {
        self.written.entry(reference).or_default().insert(Failure {
            application: ty.clone(),
            parameter: parameter.clone(),
            constraint: constraint.clone(),
        });
        true
    }

    pub(super) fn has_result(&self, site: ExprId) -> bool {
        !self.values.is_empty() && self.values.contains_key(&site)
    }

    fn owns(&self, site: ExprId, failure: &Failure) -> bool {
        self.values
            .get(&site)
            .is_some_and(|reports| reports.contains(failure))
    }
}

fn nominal_pattern(ty: &Ty) -> Option<&NominalTy> {
    match ty.kind() {
        TyKind::Struct(instance)
        | TyKind::ValueStruct(instance)
        | TyKind::Enum(instance)
        | TyKind::NativeObject(instance)
        | TyKind::Trait(instance) => Some(instance),
        _ => None,
    }
}

/// A single declared slot may be bare or carried by a unary container.
/// Don't infer a correspondence between several equal instantiated slots.
fn single_slot(ty: &Ty) -> Option<&GenericParam> {
    let slot = match ty.kind() {
        TyKind::Array(element) => element,
        TyKind::Parameter(binder) => return Some(binder),
        TyKind::Trait(_) => return None,
        _ => nominal_pattern(ty)?.single_argument()?,
    };
    match slot.kind() {
        TyKind::Parameter(binder) => Some(binder),
        _ => None,
    }
}

impl BodyChecker<'_> {
    /// Match the declaration's slot in the signature *before* substitution.
    /// For `Duo<A, B>` a predicate on slot A says nothing about B. A bare
    /// result binder is not a declared application of any nominal type.
    fn nominal_failure(
        &self,
        pattern: &Ty,
        substitution: &TypeSubstitution,
        target: &Ty,
        constraint: &NominalTy,
    ) -> Option<Failure> {
        let instance = nominal_pattern(pattern)?;
        let (parameters, bounds) =
            applications::application_contract(self.aggregates, pattern, instance)?;
        let parameter =
            parameters
                .iter()
                .zip(&instance.arguments)
                .find_map(|(parameter, argument)| {
                    if argument != target {
                        return None;
                    }
                    let slot = parameter.as_type();
                    bounds.get(&slot)?.contains(constraint).then_some(slot)
                })?;
        Some(Failure {
            application: pattern.substitute(substitution),
            parameter,
            constraint: constraint.clone(),
        })
    }

    pub(super) fn report_call_bound(
        &mut self,
        origin: &CallOrigin<'_>,
        substitution: &TypeSubstitution,
        target: &Ty,
        constraint: &NominalTy,
    ) -> bool {
        let inherited = origin.receiver.is_some_and(|(site, pattern)| {
            self.nominal_failure(pattern, substitution, target, constraint)
                .is_some_and(|failure| self.bound_reports.owns(site, &failure))
        });
        let (site, result) = origin.result;
        if let Some(failure) = self.nominal_failure(result, substitution, target, constraint) {
            let new = self
                .bound_reports
                .values
                .entry(site)
                .or_default()
                .insert(failure);
            return new && !inherited;
        }
        !inherited
    }

    pub(super) fn forward_annotation(&mut self, reference: TypeRefId, initializer: ExprId) {
        if let Some(written) = self.bound_reports.written.remove(&reference) {
            self.forward_result(initializer, written);
        }
    }

    fn forward_result(&mut self, mut site: ExprId, failures: Failures) {
        let module = &self.lowered.module;
        while let ExprKind::Block(block) = module.expr(site).kind
            && let Some(tail) = module.block(block).tail_expr()
        {
            site = tail;
        }
        self.bound_reports
            .values
            .entry(site)
            .or_default()
            .extend(failures);
    }

    /// `second<A, B>(A, B) -> B` only links the B input. `[T] -> Vec<T>`
    /// links the element, not any obligations on the containers themselves.
    pub(super) fn link_result_argument(
        &mut self,
        site: ExprId,
        function: &impl CallableSignature,
        args: ExprList<'_>,
        substitution: &TypeSubstitution,
    ) {
        if self.bound_reports.values.is_empty() || function.parameters().len() != args.len() {
            return;
        }
        let Some(slot) = single_slot(function.return_type()) else {
            return;
        };
        let Some(applied) = substitution.get(slot) else {
            return;
        };
        let mut inputs = function
            .parameters()
            .zip(args.iter())
            .filter(|((_, parameter), _)| single_slot(parameter) == Some(slot));
        let Some((_, input)) = inputs.next() else {
            return;
        };
        if inputs.next().is_some() {
            return;
        }
        // Before arguments are checked the annotation supplies context. After
        // inference an unannotated result can instead carry an input's error.
        let (source, destination) = if let Some(written) = self.bound_reports.values.get(&site) {
            (written, input)
        } else if let Some(found) = self.bound_reports.values.get(&input) {
            (found, site)
        } else {
            return;
        };
        let shared: Failures = source
            .iter()
            .filter(|failure| &failure.application == applied)
            .cloned()
            .collect();
        if !shared.is_empty() {
            self.forward_result(destination, shared);
        }
    }

    pub(super) fn record_binding_reports(&mut self, pattern: PatternId, initializer: ExprId) {
        if self.bound_reports.has_result(initializer) {
            let _: Result<(), ()> =
                self.lowered
                    .module
                    .nodes
                    .try_for_each_pattern_binding(pattern, |local, _| {
                        self.bound_reports.locals.insert(local, initializer);
                        Ok(())
                    });
        }
    }

    pub(super) fn validate_value_application(&mut self, site: ExprId, ty: &Ty, span: Span) -> bool {
        let reports = &mut self.bound_reports;
        let module = &self.lowered.module;
        applications::validate_reporting(
            applications::ApplicationContext {
                declarations: Some(self.declarations),
                catalog: self.aggregates,
                receiver: None,
            },
            ty,
            &self.scope,
            span,
            self.diagnostics,
            self.cancel,
            &mut |application, parameter, constraint| {
                if self.mode.is_solving() {
                    return true;
                }
                let failure = Failure {
                    application: application.clone(),
                    parameter: parameter.clone(),
                    constraint: constraint.clone(),
                };
                if reports.owns(site, &failure) {
                    return false;
                }
                let owns = |input| reports.owns(input, &failure);
                let written = |reference| {
                    reports
                        .written
                        .get(&reference)
                        .is_some_and(|prior| prior.contains(&failure))
                };
                let forwarded = match module.expr(site).kind {
                    ExprKind::Name { path } => match self.names.expr_resolution(site) {
                        Some(ResolvedName::Local(local)) => {
                            reports.locals.get(&local).copied().is_some_and(owns)
                        }
                        _ => path.explicit_type().is_some_and(written),
                    },
                    ExprKind::Block(block) => module.block(block).tail_expr().is_some_and(owns),
                    ExprKind::Tuple(items)
                    | ExprKind::Array {
                        elements: items, ..
                    } => items.iter().any(owns),
                    ExprKind::Range { start, end, .. } => start.into_iter().chain(end).any(owns),
                    ExprKind::Collection {
                        target, operands, ..
                    } => written(target) || application != ty && operands.iter().any(owns),
                    ExprKind::StructInit { path, .. } => {
                        path.constructor_application().is_some_and(written)
                    }
                    _ => false,
                };
                reports.values.entry(site).or_default().insert(failure);
                !forwarded
            },
        )
    }
}
