//! Checked applications of noncapturing Script functions as callable values.

use crate::{
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
    typeck::{body::BodyChecker, table::CallTarget},
    types::TypeSubstitution,
};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::{expr::ExprKind, ids::ExprId, item::function::FunctionKind};
use kagari_types::ty::{Ty, TyKind};

impl BodyChecker<'_> {
    /// Preserve lexical resolution, including aliases and block-local shadowing.
    /// Methods have their own receiver and application rules.
    pub(super) fn named_function_target(&self, site: ExprId) -> Option<CallTarget> {
        match self.names.expr_resolution(site)? {
            ResolvedName::Function(id)
                if matches!(
                    self.lowered.module.headers.functions[id.index()].kind,
                    FunctionKind::Local { .. } | FunctionKind::User
                ) =>
            {
                Some(CallTarget::Function(id))
            }
            ResolvedName::Definition(id) if id.kind() == Some(DefinitionKind::Function) => {
                Some(CallTarget::SourceFunction(id))
            }
            _ => None,
        }
    }

    /// Specializes a named function value using its own binders and ordinary bounds.
    /// The application shares checked callable facts with calls; no body executes here.
    pub(super) fn infer_named_function_value(
        &mut self,
        site: ExprId,
        expected: Option<&Ty>,
    ) -> Option<Ty> {
        if !matches!(self.lowered.module.expr(site).kind, ExprKind::Name { .. }) {
            return None;
        }
        let target = self.named_function_target(site)?;
        let function = match &target {
            CallTarget::Function(id) => self.queries().local_function(*id)?,
            CallTarget::SourceFunction(id) => self.queries().source_function(id)?.signature,
            _ => unreachable!("named function target"),
        };
        if function.implementation != FunctionImplementation::Script {
            return None;
        }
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
        self.type_table.insert_call(site, target, None);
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
