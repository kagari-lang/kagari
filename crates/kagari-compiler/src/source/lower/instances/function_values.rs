//! Named values link free functions at their owner and keep nested functions with their enclosing body.

use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_hir::hir::item::function::FunctionKind;
use kagari_mir::instruction::{Instruction, MirValue, ValueBuffer};
use kagari_sema::resolver::resolved::ResolvedName;
use kagari_types::ty::Ty;

impl<'a> InstancePlanner<'a> {
    pub(in crate::source::lower) fn function_value(
        &mut self,
        dst: MirValue,
        declaration: &DefinitionId,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<Instruction, MirLoweringError> {
        let source = self
            .declaration_module(declaration)
            .ok_or(MirLoweringError::MissingBinding("function source module"))?;
        let Some(ResolvedName::Function(function)) = source
            .environment()
            .declarations()
            .definition_target(declaration)
        else {
            return Err(MirLoweringError::MissingBinding("callable identity"));
        };
        if self.installed(declaration, &arguments)?
            || (!self.owns(declaration)
                && source.headers().functions[function.index()].kind == FunctionKind::User)
        {
            let arguments: Vec<_> = arguments.iter().map(|ty| self.encode_type(ty)).collect();
            if !self.owns(declaration) {
                self.record_foreign_origin(declaration, &arguments, span)?;
            }
            return Ok(Instruction::MakeSourceFunction {
                dst,
                target: Box::new(ConcreteFunctionIdentity {
                    declaration: declaration.clone(),
                    arguments,
                    generated: None,
                }),
            });
        }
        // A nested declaration in a foreign default method is instantiated
        // alongside the method body, with its authored identity retained.
        Ok(Instruction::MakeClosure {
            dst,
            function: self.enqueue_script(source, function, arguments, span)?,
            captures: ValueBuffer::new(),
        })
    }
}
