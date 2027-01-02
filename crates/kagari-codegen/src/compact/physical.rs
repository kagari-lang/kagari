//! Decompose surviving operations into target primitives after graph rewriting.
//! Scalar calculations keep the target's SSA representation. Only consumers of
//! raw bits request an integer carrier. Targets never have to reconstruct
//! the checked script operation.
pub mod access;
pub mod call;
pub mod enumeration;
pub mod memory;
pub mod numeric;

use super::guards::Guards;
use crate::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::{native_call::LeafHelper, representation::ValueType},
    jit::JitTrap,
    numeric_exec::payload::comparison::Comparison,
};
use kagari_types::arithmetic::OverflowPolicy;

pub fn width(ty: ValueType) -> Result<u32, BackendCompileError> {
    match ty {
        ValueType::I32 | ValueType::Char | ValueType::F32 => Ok(32),
        ValueType::I64 | ValueType::U64 | ValueType::F64 => Ok(64),
        ValueType::Bool | ValueType::Unit => Ok(1),
        _ => Err(BackendCompileError::unsupported(
            "non-scalar native representation",
        )),
    }
}

#[derive(Clone, Copy)]
pub enum Math {
    Add,
    Sub,
    Mul,
}

#[derive(Clone, Copy)]
pub enum Bin {
    Arithmetic(Math),
    Div { signed: bool },
    Rem { signed: bool },
    And,
    Or,
    Xor,
    Shl,
    Shr { signed: bool },
}

/// The result of a comparison is a predicate. Saturation truncates toward
/// zero and maps NaN to zero. Remainder uses a noncollecting ABI leaf.
pub enum Float<V> {
    Arithmetic(Math, V),
    Div(V),
    Leaf { helper: LeafHelper, rhs: V },
    Neg,
    Compare(Comparison, V),
    Resize,
    FromInt { signed: bool },
    Saturate { bits: u32, signed: bool },
}

pub trait Emit {
    type V: Copy;

    fn guards(&self) -> &Guards;

    fn overflow(&self) -> OverflowPolicy;

    fn scalar(&mut self, id: u32) -> Result<(ValueType, Self::V), BackendCompileError>;

    fn define(&mut self, id: u32, ty: ValueType, value: Self::V)
    -> Result<(), BackendCompileError>;

    /// Get the exact object representation at register width. Emitters with
    /// integer SSA carriers already have these bits. Other emitters bitcast
    /// here, at a memory, packing or hashing boundary.
    fn read_bits(&mut self, id: u32) -> Result<(ValueType, Self::V), BackendCompileError> {
        self.scalar(id)
    }

    /// Bind an integer bit pattern to a scalar after loading or unpacking.
    fn define_bits(
        &mut self,
        id: u32,
        ty: ValueType,
        bits: Self::V,
    ) -> Result<(), BackendCompileError> {
        self.define(id, ty, bits)
    }

    fn int(&mut self, bits: u32, n: i64) -> Self::V;

    fn resize(&mut self, v: Self::V, bits: u32, signed: bool) -> Self::V;

    fn bin(&mut self, op: Bin, x: Self::V, y: Self::V) -> Self::V;

    fn checked(&mut self, op: Math, signed: bool, x: Self::V, y: Self::V) -> (Self::V, Self::V);

    fn word_leaf(&mut self, helper: LeafHelper, a: Self::V, b: Self::V) -> Self::V;

    fn float(&mut self, bits: u32, op: Float<Self::V>, x: Self::V) -> Self::V;

    fn cmp(&mut self, condition: Comparison, signed: bool, x: Self::V, y: Self::V) -> Self::V;

    fn select(&mut self, condition: Self::V, yes: Self::V, no: Self::V) -> Self::V;

    fn trap_if(
        &mut self,
        fault: Self::V,
        pc: usize,
        trap: JitTrap,
    ) -> Result<(), BackendCompileError>;
}
