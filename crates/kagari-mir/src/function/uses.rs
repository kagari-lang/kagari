//! Checked callable uses extracted once from a newly completed body.

use crate::{
    function::MirFunction,
    instruction::{CallTarget, ConstructionTarget, Instruction},
    program::construction::ConstructionDemands,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication};
use kagari_types::ty::substitution::TypeTransformError;

/// Scheduling facts for concrete scheduling, not proof authority.
#[derive(Default)]
pub struct CallableUses {
    pub functions: Vec<ConcreteFunctionIdentity>,
    pub interfaces: Vec<InterfaceTableApplication>,
}

impl MirFunction {
    /// Extract source calls, interface allocations and nested selected uses.
    /// Local numeric targets already belong to the enclosing module's worklist.
    /// The caller decides whether a semantic target is already materialized.
    pub fn callable_uses(
        &self,
        demands: &mut ConstructionDemands,
        cancel: &CancellationToken,
    ) -> Result<CallableUses, TypeTransformError> {
        let mut uses = CallableUses::default();
        for instruction in self.blocks.iter().flat_map(|block| &block.instructions) {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            match instruction {
                Instruction::MakeSourceFunction { target, .. } => {
                    uses.functions.push((**target).clone());
                }
                Instruction::Call {
                    callee: CallTarget::SourceFunction(call),
                    ..
                } => {
                    uses.functions.push(ConcreteFunctionIdentity {
                        generated: None,
                        declaration: call.declaration.clone(),
                        arguments: call.arguments.clone(),
                    });
                }
                Instruction::Call {
                    callee: CallTarget::Native(import),
                    ..
                } => {
                    demands.native(import)?;
                }
                Instruction::MakeInterface {
                    target:
                        ConstructionTarget::Declared {
                            implementation,
                            arguments,
                            operations,
                            constructions,
                            ..
                        },
                    ..
                } => {
                    let instance = InterfaceTableApplication {
                        key: implementation.clone(),
                        arguments: arguments.clone(),
                    };
                    demands.declared(&instance, operations, constructions, cancel)?;
                    uses.interfaces.push(instance);
                }
                _ => {}
            }
            for call in instruction.selected_callables() {
                cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                uses.functions.push(call.instance.clone());
            }
        }
        Ok(uses)
    }
}
