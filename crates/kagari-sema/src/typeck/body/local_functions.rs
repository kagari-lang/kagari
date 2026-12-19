//! Checked applications of noncapturing local declarations as callable values.

use crate::{
    resolver::resolved::ResolvedName,
    typeck::{body::BodyChecker, table::CallTarget},
    types::TypeSubstitution,
};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{ExprId, FunctionId},
    item::function::FunctionKind,
};
use kagari_types::ty::{Ty, TyKind};

impl BodyChecker<'_> {
    /// Selects only a lexical named function, never a module function or method.
    pub(super) fn local_function_id(&self, site: ExprId) -> Option<FunctionId> {
        let ResolvedName::Function(id) = self.names.expr_resolution(site)? else {
            return None;
        };
        matches!(
            self.lowered.module.headers.functions[id.index()].kind,
            FunctionKind::Local { .. }
        )
        .then_some(id)
    }

    /// Specializes a local function value using its own binders and ordinary bounds.
    /// The application shares checked callable facts with calls; no body executes here.
    pub(super) fn infer_local_function_value(
        &mut self,
        site: ExprId,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        if !matches!(self.lowered.module.expr(site).kind, ExprKind::Name { .. }) {
            return None;
        }
        let id = self.local_function_id(site)?;
        let function = self.queries().local_function(id)?;
        let template = Ty::new(TyKind::Function {
            params: function.params.iter().map(|p| p.ty.clone()).collect(),
            result: Box::new(function.return_type.clone()),
        });
        let mut substitution = TypeSubstitution::default();
        self.seed_explicit_arguments(site, &function.generic_params, &mut substitution);
        if let Some(expected) = expected {
            self.infer_substitution(
                &template,
                expected,
                &function.generic_params,
                &mut substitution,
            )
            .ok()?;
        }
        let Some(arguments) = self.finish_inferred_arguments(
            &mut substitution,
            &function.generic_params,
            &function.name,
            site,
            false,
        ) else {
            return Some(Ty::unknown());
        };
        self.check_generic_call_bounds(&function.bounds, &substitution, site);
        self.type_table
            .insert_call(site, CallTarget::Function(id), None);
        self.type_table.insert_type_arguments(site, arguments);
        let signature = self.apply_callable_signature(function, &substitution);
        let value = Ty::new(TyKind::Function {
            params: signature.params.clone(),
            result: Box::new(signature.return_type.clone()),
        });
        self.record_applied_signature(site, signature);
        Some(value)
    }
}
