//! Compilation of projected Compact scalar operations.
#[cfg(test)]
mod tests;

use crate::{
    CraneliftBackend, entry, internal_error, jit,
    scalar::{LoweredValue, ScalarType, emit_binary, emit_unit},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Module};
use kagari_codegen::{
    compact::{CompactEntryBackend, CompactScalarSink},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::{
        compact_native_call::overflow_status,
        native_call::{JIT_VALUE_TAG_BOOL, JIT_VALUE_TAG_I32, JIT_VALUE_TAG_UNIT, JitValue},
        representation::ValueType,
    },
    ids::FunctionRef,
    native::{ExecutableFunctionArtifact, NativeCompilationProduct},
    operations::BinaryOp,
};

// SAFETY: this uses the same scalar lowering and Compact ABI as AOT. Admission
// precedes finalization, and the product owns its pages without the compiler.
unsafe impl CompactEntryBackend for CraneliftBackend {
    fn compile_projected_entry(
        &self,
        function: FunctionRef,
        project: impl FnOnce(
            &mut dyn CompactScalarSink,
        ) -> Result<(usize, Option<u32>), BackendCompileError>,
        admit: impl FnOnce(&ExecutableFunctionArtifact) -> Result<(), BackendCompileError>,
    ) -> Result<NativeCompilationProduct, BackendCompileError> {
        let (native, ()) = jit::compile(self.isa.clone(), |module| {
            let (id, artifact) = lower(module, self, function, |sink| project(sink))?;
            admit(&artifact)?;
            Ok((id, artifact, ()))
        })?;
        Ok(native)
    }
}

pub(super) fn lower<M: Module>(
    module: &mut M,
    backend: &CraneliftBackend,
    id: FunctionRef,
    project: impl FnOnce(
        &mut CompactScalarEmitter<'_, '_>,
    ) -> Result<(usize, Option<u32>), BackendCompileError>,
) -> Result<(FuncId, ExecutableFunctionArtifact), BackendCompileError> {
    let symbol = format!("kagari_compact_{}", id.index());
    entry::lower(
        module,
        &backend.configuration,
        id,
        symbol,
        |builder, abi| {
            let mut sink = CompactScalarEmitter {
                builder,
                abi,
                slots: Vec::new(),
            };
            let (pc, value) = project(&mut sink)?;
            sink.poll(pc)?;
            match value {
                Some(slot) => sink.read(slot),
                None => Ok(emit_unit(sink.builder)),
            }
        },
    )
}

/// A receiver for scalar operations projected from one verified Compact body.
/// Slots are declared in bank order. Callers project existing checked facts;
/// the emitter does not authorize an object to stand in for a different body.
pub struct CompactScalarEmitter<'a, 'f> {
    builder: &'a mut FunctionBuilder<'f>,
    abi: &'a mut entry::ScalarEntry,
    slots: Vec<ScalarSlot>,
}

struct ScalarSlot {
    ty: ScalarType,
    value: Option<LoweredValue>,
}

impl CompactScalarEmitter<'_, '_> {
    pub fn slot(&mut self, ty: ValueType) -> Result<(), BackendCompileError> {
        let ty = match ty {
            ValueType::Unit => ScalarType::Unit,
            ValueType::Bool => ScalarType::Bool,
            ValueType::I32 => ScalarType::I32,
            _ => {
                return Err(BackendCompileError::unsupported(format!(
                    "unsupported Compact scalar slot: {ty:?}"
                )));
            }
        };
        self.slots.push(ScalarSlot { ty, value: None });
        Ok(())
    }

    pub fn poll(&mut self, pc: usize) -> Result<(), BackendCompileError> {
        checked_pc(pc)?;
        self.abi.poll(self.builder, pc);
        Ok(())
    }

    pub fn constant(&mut self, dst: u32, value: JitValue) -> Result<(), BackendCompileError> {
        let ty = match value.tag {
            JIT_VALUE_TAG_UNIT if value.payload == 0 => ScalarType::Unit,
            JIT_VALUE_TAG_BOOL if matches!(value.payload, 0 | 1) => ScalarType::Bool,
            JIT_VALUE_TAG_I32 if i32::try_from(value.payload).is_ok() => ScalarType::I32,
            _ => return Err(internal_error("invalid Compact scalar constant")),
        };
        let value = ty.constant(self.builder, value.payload);
        self.define(dst, value)
    }

    pub fn copy(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        self.define(dst, self.read(src)?)
    }

    /// `rhs` names a scalar slot (`Ok`) or carries an i32 immediate (`Err`).
    pub fn binary_i32(
        &mut self,
        pc: usize,
        op: BinaryOp,
        dst: u32,
        lhs: u32,
        rhs: Result<u32, i32>,
    ) -> Result<(), BackendCompileError> {
        let lhs = self.read(lhs)?;
        let rhs = match rhs {
            Ok(slot) => self.read(slot)?,
            Err(value) => ScalarType::I32.constant(self.builder, i64::from(value)),
        };
        if lhs.ty != ScalarType::I32 || rhs.ty != ScalarType::I32 {
            return Err(internal_error(
                "Compact i32 binary operands require exact i32 slots",
            ));
        }
        let checked = matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul);
        let overflow = match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let status = checked_pc(pc)?;
                Some(self.abi.compact_overflow_at(self.builder, pc, status))
            }
            BinaryOp::Eq | BinaryOp::Lt => None,
            _ => {
                return Err(BackendCompileError::unsupported(format!(
                    "unsupported Compact i32 operation: {op:?}"
                )));
            }
        };
        let value = emit_binary(self.builder, op, lhs, rhs, overflow)?;
        if checked {
            // Overflow wins over cancellation at this arithmetic operation.
            // Poll only on the successful path and before publishing the slot.
            self.abi.poll(self.builder, pc);
        }
        self.define(dst, value)
    }

    fn read(&self, index: u32) -> Result<LoweredValue, BackendCompileError> {
        self.slots
            .get(index as usize)
            .and_then(|slot| slot.value)
            .ok_or_else(|| internal_error("read of unknown or undefined Compact scalar slot"))
    }

    fn define(&mut self, index: u32, value: LoweredValue) -> Result<(), BackendCompileError> {
        let slot = self
            .slots
            .get_mut(index as usize)
            .filter(|slot| slot.ty == value.ty)
            .ok_or_else(|| internal_error("unknown Compact scalar slot or exact type mismatch"))?;
        slot.value = Some(value);
        Ok(())
    }
}

impl CompactScalarSink for CompactScalarEmitter<'_, '_> {
    fn slot(&mut self, ty: ValueType) -> Result<(), BackendCompileError> {
        self.slot(ty)
    }

    fn poll(&mut self, pc: usize) -> Result<(), BackendCompileError> {
        self.poll(pc)
    }

    fn constant(&mut self, dst: u32, value: JitValue) -> Result<(), BackendCompileError> {
        self.constant(dst, value)
    }

    fn copy(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        self.copy(dst, src)
    }

    fn binary_i32(
        &mut self,
        pc: usize,
        op: BinaryOp,
        dst: u32,
        lhs: u32,
        rhs: Result<u32, i32>,
    ) -> Result<(), BackendCompileError> {
        self.binary_i32(pc, op, dst, lhs, rhs)
    }
}

fn checked_pc(pc: usize) -> Result<i32, BackendCompileError> {
    overflow_status(pc).ok_or_else(|| internal_error("Compact word PC exceeds native status range"))
}
