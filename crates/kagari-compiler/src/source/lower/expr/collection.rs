//! Collection constructors and insertions are ordinary calls interleaved with operands.

use crate::source::lower::{
    MirLoweringError,
    completion::{
        Completion::{Diverged, Normal},
        Lowered,
    },
    instances::methods::{MethodApplication, MethodOperation},
    state::FunctionLowerer,
};
use kagari_base::span::Span;
use kagari_hir::hir::{expr::CollectionForm, ids::ExprId};
use kagari_mir::instruction::{Constant, Instruction, OperationResult};
use kagari_sema::typeck::table::ResolvedCollection;
use kagari_types::{language::Protocol, scalar::BuiltinType};

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_collection(
        &mut self,
        target: Span,
        form: CollectionForm,
        operands: &[ExprId],
        fact: ResolvedCollection,
    ) -> Lowered {
        let (width, role) = match form {
            CollectionForm::Repeat => {
                let Normal(args) = self.lower_values(operands)? else {
                    return Ok(Diverged);
                };
                return self.with_debug_span(target, |this| {
                    this.lower_applied_operator(
                        fact.constructor,
                        fact.receiver,
                        &this.protocol_method(Protocol::FromRepeat, 0)?,
                        &args,
                    )
                });
            }
            CollectionForm::Empty | CollectionForm::Elements => (1, Protocol::FromElements),
            CollectionForm::Entries => (2, Protocol::FromEntries),
        };
        let Normal(collection) = self.with_debug_span(target, |this| {
            let count = (operands.len() / width) as u64;
            let hint = this.lower_constant(Constant::U64(count), BuiltinType::U64)?;
            this.lower_applied_operator(
                fact.constructor,
                fact.receiver.clone(),
                &this.protocol_method(Protocol::CollectionLiteral, 0)?,
                &[hint],
            )
        })?
        else {
            return Ok(Diverged);
        };

        // Resolve one call target per literal, only if an insertion is reached.
        let mut insertion = None;
        for item in operands.chunks(width) {
            let Normal(mut args) = self.lower_values(item)? else {
                return Ok(Diverged);
            };
            let span = Span::new(
                self.expression_span(item[0]).start,
                self.expression_span(item[width - 1]).end,
            );
            let callee = match &insertion {
                Some(callee) => callee,
                None => {
                    let plan = self.planner.method_plan(
                        MethodApplication {
                            interface: fact.insertion.as_ref().ok_or(
                                MirLoweringError::MissingBinding("collection insertion protocol"),
                            )?,
                            receiver: &fact.receiver,
                            method: &self.protocol_method(role, 0)?,
                            arguments: &[],
                        },
                        &self.instance.substitution,
                        &self.implementation_bounds,
                        span,
                    )?;
                    let MethodOperation::Call(callee) = plan.operation else {
                        return Err(MirLoweringError::MissingBinding(
                            "collection insertion call",
                        ));
                    };
                    insertion.insert(callee)
                }
            };
            args.insert(0, collection);
            self.with_debug_span(span, |this| {
                this.emit(Instruction::Call {
                    dst: OperationResult::DiscardUnit,
                    callee: callee.clone(),
                    args,
                });
            });
        }
        Ok(Normal(collection))
    }
}
