//! Await checks the current callable context and preserves its completed output.

use crate::typeck::{BodyTypeEnv, asynchronous, body::BodyChecker};
use kagari_hir::hir::ids::ExprId;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::Ty;

impl BodyChecker<'_> {
    pub(super) fn infer_await(
        &mut self,
        site: ExprId,
        operand: ExprId,
        env: &mut BodyTypeEnv,
        _expected: Option<&Ty>,
    ) -> Ty {
        if !self.async_body {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::AwaitOutsideAsync)
                    .with_span(self.lowered.module.expr_span(site)),
            );
        }
        // The outer expectation constrains the completed output; imposing
        // Future<T> on the operand would incorrectly reject a Task<T>.
        let operand_type = self.infer_expr_type_expected(operand, env, None);
        if operand_type.is_never() {
            return operand_type;
        }
        if let Some(output) = asynchronous::await_output(self.declarations, &operand_type) {
            return output.clone();
        }
        if !operand_type.is_unresolved() {
            self.diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidAwaitOperand {
                    type_name: self.declarations.display_type(&operand_type),
                })
                .with_span(self.lowered.module.expr_span(operand)),
            );
        }
        Ty::error()
    }
}
