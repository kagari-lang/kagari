//! Infer numeric literal types from context and validate their representable values.
//! Scalar facts preserve checked literal values for constant evaluation and lowering.

use crate::typeck::{body::BodyChecker, inference::InferVarKind, scalar::ScalarValue};
use kagari_hir::hir::{
    expr::literal::{Literal, LiteralKind},
    ids::ExprId,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    literal,
};
use kagari_types::{
    surface as standard_surface,
    ty::{Ty, TyKind},
};

impl BodyChecker<'_> {
    pub(super) fn infer_numeric_literal(
        &mut self,
        site: ExprId,
        literal: &Literal,
        expected: Option<&Ty>,
        negative: bool,
    ) -> Ty {
        let (_, suffix) = literal::numeric_literal_parts(&literal.text);
        let suffix = suffix.and_then(standard_surface::builtin_type);
        let kind = if literal.kind == LiteralKind::Float {
            InferVarKind::Float
        } else {
            InferVarKind::Int
        };
        let ty = if let Some(suffix) = suffix {
            Ty::builtin(suffix)
        } else if self.is_direct() {
            let Some(expected) = expected.filter(|ty| kind.accepts(ty)) else {
                self.require_inference();
                return Ty::unknown();
            };
            expected.clone()
        } else if self.mode.uses_inference() {
            let variable = self.inference.numeric_variable(site, kind);
            if let Some(expected) = expected {
                self.constrain_types(&variable, expected);
            }
            self.inference.deep_resolve(&variable)
        } else {
            expected
                .cloned()
                .unwrap_or_else(|| Ty::builtin(kind.fallback().expect("numeric literal kind")))
        };
        if self.mode.is_solving() && matches!((ty).kind(), TyKind::Infer(_)) {
            return ty;
        }
        let target = match ty.kind() {
            TyKind::Builtin(ty) => Some(*ty),
            _ => None,
        };
        match ScalarValue::parse_expected(literal, target, negative) {
            Ok(value) => {
                let ty = value.ty();
                self.type_table.insert_scalar(site, value);
                ty
            }
            Err(reason) => {
                self.diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidLiteral {
                        reason: reason.to_string(),
                    })
                    .with_span(self.lowered.module.expr_span(site)),
                );
                Ty::error()
            }
        }
    }
}
