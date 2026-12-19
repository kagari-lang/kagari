//! Checked callable uses extracted once from a newly completed body.

use crate::{
    function::MirFunction,
    instruction::{CallTarget, ConstructionTarget, Instruction},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    native_import::NativeImport,
};
use kagari_types::ty::substitution::TypeTransformError;

/// Scheduling facts for concrete scheduling, not proof authority.
/// Native imports borrow the body; all identity/application records are owned.
#[derive(Default)]
pub struct CallableUses<'a> {
    pub functions: Vec<ConcreteFunctionIdentity>,
    pub interfaces: Vec<InterfaceTableApplication>,
    pub natives: Vec<&'a NativeImport>,
}

impl MirFunction {
    /// Extract source calls, interface allocations and nested selected uses.
    /// Local numeric targets already belong to the enclosing module's worklist.
    /// The caller decides whether a semantic target is already materialized.
    pub fn callable_uses(
        &self,
        cancel: &CancellationToken,
    ) -> Result<CallableUses<'_>, TypeTransformError> {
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
                    uses.natives.push(import);
                }
                Instruction::MakeInterface {
                    target:
                        ConstructionTarget::Declared {
                            implementation,
                            arguments,
                            ..
                        },
                    ..
                } => uses.interfaces.push(InterfaceTableApplication {
                    key: implementation.clone(),
                    arguments: arguments.clone(),
                }),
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
