//! Checked protocol calls and ordinary variant identities selected for one `?`.
use crate::{
    hir::ids::ExprId,
    typeck::table::{ResolvedCall, TypeTable},
    types::TypeId,
};
use kagari_common::identity::definition::DefinitionId;

/// Checked branch/residual calls and ordinary enum variants selected for one postfix `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPropagation {
    /// Selected Try branch operation on the operand.
    pub branch: ResolvedCall,
    /// Selected conversion used on the early-return residual path.
    pub from_residual: ResolvedCall,
    /// Enclosing return type expected by residual conversion.
    pub return_type: TypeId,
    /// Canonical variant selecting the residual/early-return branch.
    pub break_variant: DefinitionId,
    /// Canonical variant carrying the successful output.
    pub continue_variant: DefinitionId,
}

impl TypeTable {
    pub(crate) fn insert_propagation(&mut self, id: ExprId, fact: ResolvedPropagation) {
        self.propagations.insert(id, fact);
    }
}

impl TypeTable {
    /// Borrows the recorded propagation contract, or `None` when selection did not publish one.
    pub fn propagation(&self, id: ExprId) -> Option<&ResolvedPropagation> {
        self.propagations.get(&id)
    }
}
