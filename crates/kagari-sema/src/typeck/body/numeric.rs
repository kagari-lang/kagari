//! Infer numeric literal types from context and validate their representable values.
//! Scalar facts preserve checked literal values for constant evaluation and lowering.

use crate::typeck::{body::BodyChecker, inference::InferVarKind, scalar::ScalarValue};
use kagari_hir::hir::{
    expr::{
        ExprKind,
        literal::{Literal, LiteralKind},
    },
    ids::ExprId,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    literal,
};
use kagari_types::{
    scalar::BuiltinType,
    surface as standard_surface,
    ty::{Ty, TyKind},
};

impl BodyChecker<'_> {
    /// Offer a decimal spelling only when removing the two authored quotes is
    /// sufficient. HIR string values have already lost escapes and raw delimiters.
    pub(super) fn unquoted_integer(
        &self,
        site: ExprId,
        found: &Ty,
        expected: &Ty,
    ) -> Option<String> {
        let (TyKind::Builtin(BuiltinType::String), TyKind::Builtin(target)) =
            (found.kind(), expected.kind())
        else {
            return None;
        };
        let (min, max) = target.integer_bounds()?;
        let ExprKind::Literal(literal) = self.lowered.module.expr(site).kind else {
            return None;
        };
        // Both u64::MAX and the signed spelling of i64::MIN occupy 20 bytes.
        if literal.kind != LiteralKind::String || literal.text.len() > 20 {
            return None;
        }
        let span = self.lowered.module.expr_span(site);
        let token = self.lowered.source.text().get(span.start..span.end)?;
        let text = token.strip_prefix('"')?.strip_suffix('"')?;
        if text != literal.text {
            return None;
        }
        let digits = match text.strip_prefix('-') {
            Some(_) if min >= 0 => return None,
            Some(unsigned) => unsigned,
            None => text,
        };
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let value = text.parse::<i128>().ok()?;
        (min..=max).contains(&value).then(|| text.to_owned())
    }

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
