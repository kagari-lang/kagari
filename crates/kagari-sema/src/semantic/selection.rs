//! Selection of executable bodies for semantic preparation.

use kagari_hir::hir::ids::FunctionId;

/// Internal analysis selection, not a source declaration or a runtime function ID.
///
/// For `fn a() {} fn b() {}`, All selects both function bodies and Function(a_id)
/// selects a for a body query; signature/constant prerequisites are prepared
/// separately. The enclosed FunctionId belongs to the matching module lowering.
#[derive(Debug, Clone, Copy)]
pub(crate) enum BodySelection {
    /// Prepare constant prerequisites without checking runtime initializers or functions.
    Constants,
    /// Check all function bodies in the prepared module.
    All,
    /// Check runtime static initializers and their local declarations.
    Initializers,
    /// Check the selected function slot after preparing its analysis prerequisites.
    Function(FunctionId),
}

impl BodySelection {
    pub(crate) fn includes(self, id: FunctionId) -> bool {
        matches!(self, Self::All) || matches!(self, Self::Function(selected) if selected == id)
    }
}
