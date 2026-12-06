//! Checked protocol calls and ordinary variant identities selected for one `?`.
use crate::{
    semantic::body_slots::BodyNode,
    typeck::table::{ResolvedCall, TypeTable},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::hir::ids::ExprId;
use kagari_types::ty::Ty;

/// Checked branch/residual calls and ordinary enum variants selected for one postfix `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPropagation<C = ResolvedCall> {
    /// Selected Try branch operation on the operand.
    pub branch: C,
    /// Selected conversion used on the early-return residual path.
    pub from_residual: C,
    /// Enclosing return type expected by residual conversion.
    pub return_type: Ty,
    /// Canonical variant selecting the residual/early-return branch.
    pub break_variant: DefinitionId,
    /// Canonical variant carrying the successful output.
    pub continue_variant: DefinitionId,
}

impl TypeTable {
    pub(crate) fn insert_propagation(&mut self, id: ExprId, fact: ResolvedPropagation) {
        let fact = ResolvedPropagation {
            branch: self.store_call(id, fact.branch),
            from_residual: self.store_call(id, fact.from_residual),
            return_type: fact.return_type,
            break_variant: fact.break_variant,
            continue_variant: fact.continue_variant,
        };
        self.bodies
            .get_mut(id)
            .propagations
            .insert(id.relative(), fact);
    }

    /// Projects the recorded propagation contract into the active lowering.
    pub fn propagation(&self, id: ExprId) -> Option<ResolvedPropagation> {
        let fact = self.bodies.get(id)?.propagations.get(&id.relative())?;
        Some(ResolvedPropagation {
            branch: self.project_call(id, &fact.branch),
            from_residual: self.project_call(id, &fact.from_residual),
            return_type: fact.return_type.clone(),
            break_variant: fact.break_variant.clone(),
            continue_variant: fact.continue_variant.clone(),
        })
    }
}
