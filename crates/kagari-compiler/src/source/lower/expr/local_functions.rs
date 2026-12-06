//! Empty-capture callable values from admitted canonical function applications.

use crate::source::lower::{MirLoweringError, state::FunctionLowerer};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::abi::representation::ValueType;
use kagari_hir::hir::ids::ExprId;
use kagari_mir::instruction::{Instruction, MirValue, ValueBuffer};
use kagari_types::ty::Ty;

impl FunctionLowerer<'_, '_> {
    pub(super) fn lower_local_function_value(
        &mut self,
        expr: ExprId,
        declaration: DefinitionId,
        arguments: &[Ty],
    ) -> Result<MirValue, MirLoweringError> {
        let span = self.expression_span(expr);
        let arguments = self
            .planner
            .arguments(arguments, &self.instance.substitution, span)?;
        let function = self
            .planner
            .enqueue_local_function_value(&declaration, arguments, span)?;
        let dst = self.alloc_temp(ValueType::HeapObject);
        self.emit(Instruction::MakeClosure {
            dst,
            function,
            captures: ValueBuffer::new(),
        });
        Ok(dst)
    }
}
