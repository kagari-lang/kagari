//! Select only the evaluated operand prefix before requiring a parent's operation facts.

use crate::source::elaborate::{ElaborationError, build::Builder};
use kagari_hir::hir::{
    expr::{CollectionForm, ExprKind, ops::BinaryOp},
    ids::ExprId,
};
use kagari_sema::typeck::table::CallTarget;

impl Builder<'_, '_> {
    pub(super) fn match_arm_can_continue(
        &mut self,
        id: ExprId,
        index: usize,
    ) -> Result<bool, ElaborationError> {
        let result = self
            .completion
            .match_arm_can_continue(id, index, self.cancel)
            .map_err(|_| ElaborationError::Cancelled)?;
        self.require(result, self.input.expression_span(id), "foreign match arm")
    }

    pub(super) fn diverging_prefix(
        &mut self,
        id: ExprId,
        syntax: &ExprKind<'_>,
    ) -> Result<Option<Vec<ExprId>>, ElaborationError> {
        let span = self.input.expression_span(id);
        let facts = self.require(self.input.expression_facts(id), span, "foreign expression")?;
        let operands = match syntax {
            ExprKind::Call { callee, args, .. } => {
                // A member selector is not a value, but its evaluation can exit.
                if !self.completes(*callee)? {
                    self.expression(*callee)?;
                    return Ok(Some(vec![*callee]));
                }
                let receiver = facts.call.as_ref().and_then(|call| {
                    if matches!(call.target, CallTarget::TerminatingCallee) {
                        None
                    } else {
                        call.receiver
                    }
                });
                receiver.into_iter().chain(args.iter()).collect()
            }
            ExprKind::Prefix { expr, .. }
            | ExprKind::Cast { expr, .. }
            | ExprKind::Await { expr }
            | ExprKind::Propagate { expr }
            | ExprKind::FormatPart { expr, .. }
            | ExprKind::Field { receiver: expr, .. } => vec![*expr],
            ExprKind::Binary {
                lhs,
                op: BinaryOp::AndAnd | BinaryOp::OrOr,
                ..
            } => vec![*lhs],
            ExprKind::Binary { lhs, rhs, .. } => vec![*lhs, *rhs],
            ExprKind::Index { receiver, index } => vec![*receiver, *index],
            ExprKind::ArrayRepeat { value, count } => vec![*value, *count],
            ExprKind::Collection {
                form: CollectionForm::Repeat,
                operands,
                ..
            } => operands.iter().collect(),
            // Other collections construct before their operands and insert between them.
            ExprKind::Collection { .. } => return Ok(None),
            ExprKind::Range { start, end, .. } => start.iter().chain(end).copied().collect(),
            ExprKind::Return(value) | ExprKind::Break(value) => value.iter().copied().collect(),
            ExprKind::For { iterable, .. } => vec![*iterable],
            ExprKind::If { condition, .. } | ExprKind::While { condition, .. } => {
                vec![condition.value()]
            }
            ExprKind::Match { scrutinee, .. } => vec![*scrutinee],
            ExprKind::StructInit { fields, base, .. } => fields
                .iter()
                .map(|field| field.value)
                .chain(base.iter().copied())
                .collect(),
            ExprKind::InterpolatedString(elements)
            | ExprKind::Tuple(elements)
            | ExprKind::Array { elements, .. } => elements.iter().collect(),
            // Structural branches and nested callable roots have separate evaluation boundaries.
            ExprKind::Missing
            | ExprKind::Name { .. }
            | ExprKind::Literal(_)
            | ExprKind::Block(_)
            | ExprKind::Continue
            | ExprKind::Loop { .. }
            | ExprKind::Closure { .. }
            | ExprKind::AsyncBlock { .. } => return Ok(None),
        };
        for (index, operand) in operands.iter().copied().enumerate() {
            if !self.completes(operand)? {
                let prefix = operands[..=index].to_vec();
                for value in &prefix {
                    self.expression(*value)?;
                }
                return Ok(Some(prefix));
            }
        }
        Ok(None)
    }
}
