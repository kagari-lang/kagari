//! Resolve options into ordinary calls and typed scalar constants. Only
//! the captured name is evaluated, exactly once at its original position.
use crate::{
    hir::{
        expr::{
            LoweredExpr, LoweredExprPath,
            literal::{Literal, LiteralKind},
        },
        ids::ExprId,
    },
    lower::context::{Lowerer, syntax_span},
};
use kagari_syntax::ast::{borrow::Ast, expr::Interpolation};
use smallvec::SmallVec;

impl Lowerer {
    pub(super) fn format_part(&mut self, part: Ast<'_, Interpolation>, expr: ExprId) -> ExprId {
        let span = syntax_span(&part);
        let display = LoweredExpr::FormatPart {
            expr,
            debug: part.debug(),
        };
        let Some(spec) = part.spec() else {
            return self.alloc_expr(span, display);
        };
        let sign = u32::from(spec.plus);
        let (name, value, default_align, options): (_, _, _, &[u32]) =
            match (spec.mode, spec.precision) {
                (Some(mode @ ('x' | 'X' | 'b' | 'o')), _) => (
                    "integer",
                    expr,
                    '>',
                    &[sign, u32::from(mode), u32::from(spec.prefix)],
                ),
                (Some('e' | 'E'), _) | (_, Some(_)) => (
                    "real",
                    expr,
                    '>',
                    &[
                        sign,
                        u32::from(spec.mode.unwrap_or('f')),
                        spec.precision.unwrap_or(u32::MAX),
                    ],
                ),
                _ if spec.zero || spec.plus => ("number", expr, '>', &[sign]),
                _ => ("pad", self.alloc_expr(span, display), '<', &[]),
            };
        let alignment = if spec.zero {
            '0'
        } else {
            spec.align.unwrap_or(default_align)
        };
        let mut args = SmallVec::new();
        args.push(value);
        let layout = [spec.width, u32::from(spec.fill), u32::from(alignment)];
        for n in layout.iter().chain(options) {
            args.push(self.alloc_expr(
                span,
                LoweredExpr::Literal(Literal {
                    kind: LiteralKind::Number,
                    text: format!("{n}u32"),
                }),
            ));
        }
        let path = ["core", "fmt", name].into_iter().collect();
        let callee = self.alloc_expr(
            span,
            LoweredExpr::Name {
                path: LoweredExprPath::Absolute(path),
            },
        );
        self.alloc_expr(
            span,
            LoweredExpr::Call {
                callee,
                args,
                type_args: None,
            },
        )
    }
}
