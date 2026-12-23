use crate::ids::{BlockId, InstanceId, LocalId, ModuleSlotId, TempId};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    abi::representation::ValueType,
    builtin_bridges::RuntimePrimitive,
    call_contracts::{
        construction::evidence::ConstructionWitness, interface::InterfaceCallContract,
    },
    declarations::host::HostFieldRef,
    effects::{EffectSet, runtime_primitive_effects},
    exec_types::{ConcreteFunctionIdentity, bridges::InterfaceTableKey},
    native_import::NativeImport,
    native_import::callables::NativeCallableApplication,
    numeric_exec::{NumericConversion, NumericOperation},
    operations::{BinaryOp, UnaryOp},
};
use kagari_types::ty::{NominalTy, Ty};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

mod operands;
mod rewrite;

/// An exact selected table application or a capability supplied by a checked bound.
/// Bound targets retain the source receiver and complete interface application;
/// execution resolves them only in the current generic construction environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstructionTarget {
    Declared {
        implementation: InterfaceTableKey,
        arguments: Vec<Ty>,
        operations: Vec<NativeCallableApplication>,
        constructions: Vec<ConstructionWitness>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirValue {
    pub temp: TempId,
    pub ty: ValueType,
}

/// Normal completion and SSA definition for a call or await.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum OperationResult {
    /// The operation completes with a value, including a materialized Unit.
    Value(MirValue),
    /// The operation returns Unit without defining a temporary.
    DiscardUnit,
    /// The operation returns Never and ends the block at Unreachable.
    Diverges,
}

impl OperationResult {
    /// The SSA destination, if normal completion defines one.
    pub fn value(self) -> Option<MirValue> {
        match self {
            Self::Value(value) => Some(value),
            Self::DiscardUnit | Self::Diverges => None,
        }
    }

    pub(crate) fn representation(self) -> ValueType {
        match self {
            Self::Value(value) => value.ty,
            Self::DiscardUnit => ValueType::Unit,
            Self::Diverges => ValueType::Never,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AggregateFieldRef {
    pub owner: NominalTy,
    pub slot: usize,
}

#[derive(Debug, Clone)]
pub enum Instruction {
    Await {
        dst: OperationResult,
        value: MirValue,
        future: Ty,
    },
    Convert {
        dst: MirValue,
        src: MirValue,
        conversion: NumericConversion,
    },
    Numeric {
        dst: MirValue,
        operation: NumericOperation,
        lhs: MirValue,
        rhs: Option<MirValue>,
    },

    LoadConst {
        dst: MirValue,
        constant: Constant,
    },
    LoadLocal {
        dst: MirValue,
        local: LocalId,
    },
    LoadModule {
        dst: MirValue,
        slot: ModuleSlotId,
    },
    StoreLocal {
        local: LocalId,
        src: MirValue,
    },
    StoreModule {
        slot: ModuleSlotId,
        src: MirValue,
    },
    Move {
        dst: MirValue,
        src: MirValue,
    },
    Unary {
        dst: MirValue,
        op: UnaryOp,
        operand: MirValue,
    },
    Binary {
        dst: MirValue,
        op: BinaryOp,
        lhs: MirValue,
        rhs: MirValue,
    },
    Call {
        dst: OperationResult,
        callee: CallTarget,
        args: ValueBuffer,
    },
    MakeTuple {
        dst: MirValue,
        elements: ValueBuffer,
    },
    MakeRange {
        dst: MirValue,
        start: Option<MirValue>,
        end: Option<MirValue>,
        ty: Ty,
    },
    RepeatArray {
        element: Ty,
        dst: MirValue,
        value: MirValue,
        count: MirValue,
    },
    MakeArray {
        element: Ty,
        dst: MirValue,
        elements: ValueBuffer,
    },
    /// Capture every resume parameter without entering its body.
    MakeFuture {
        dst: MirValue,
        function: InstanceId,
        arguments: ValueBuffer,
        future: Ty,
    },
    /// A named value supplied by a dependency. The destination carries its signature.
    MakeSourceFunction {
        dst: MirValue,
        target: Box<ConcreteFunctionIdentity>,
    },
    MakeClosure {
        dst: MirValue,
        function: InstanceId,
        captures: ValueBuffer,
    },
    MakeCell {
        dst: MirValue,
        value: MirValue,
    },
    ReadCell {
        dst: MirValue,
        cell: MirValue,
    },
    WriteCell {
        cell: MirValue,
        value: MirValue,
    },
    UpcastInterface {
        dst: MirValue,
        value: MirValue,
        source: NominalTy,
        target: NominalTy,
    },
    MakeInterface {
        dst: MirValue,
        value: MirValue,
        target: ConstructionTarget,
    },
    MakeStruct {
        dst: MirValue,
        structure: NominalTy,
        fields: StructFieldInitBuffer,
    },
    MakeEnum {
        dst: MirValue,
        enumeration: NominalTy,
        variant: usize,
        fields: ValueBuffer,
    },
    TestEnumVariant {
        dst: MirValue,
        value: MirValue,
        enumeration: NominalTy,
        variant: usize,
    },
    ReadEnumPayload {
        dst: MirValue,
        value: MirValue,
        enumeration: NominalTy,
        variant: usize,
        index: usize,
    },
    ReadAggregateField {
        dst: MirValue,
        base: MirValue,
        field: AggregateFieldRef,
    },
    WriteAggregateField {
        base: MirValue,
        field: AggregateFieldRef,
        value: MirValue,
    },
    ReadAggregateIndex {
        dst: MirValue,
        base: MirValue,
        index: MirValue,
    },
    WriteAggregateIndex {
        base: MirValue,
        index: MirValue,
        value: MirValue,
    },
    /// Invoke the getter for one declared field on a Host handle.
    HostGetField {
        dst: MirValue,
        receiver: MirValue,
        field: HostFieldRef,
    },
    /// Invoke the setter for one declared field on a writable Host handle.
    HostSetField {
        receiver: MirValue,
        field: HostFieldRef,
        value: MirValue,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Terminator {
    Return(Option<MirValue>),
    Jump(BlockId),
    Branch {
        cond: MirValue,
        then_block: BlockId,
        else_block: BlockId,
    },
    Unreachable,
}

#[derive(Debug, Clone)]
pub enum CallTarget {
    SourceFunction(Box<SourceFunctionContract>),
    Function(InstanceId),
    InterfaceMethod(Box<InterfaceCallContract>),
    Native(Box<NativeImport>),
    Value(MirValue),
    Closure {
        value: MirValue,
        params: Vec<ValueType>,
        return_type: ValueType,
    },
    RuntimePrimitive(RuntimePrimitive),
    RuntimeHelper(RuntimeHelper),
}

/// Necessary instruction-level proofs, independent of liveness, operand
/// availability and source observations at a particular program point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Legality {
    pub(crate) delete_if_unused: bool,
    pub(crate) speculate: bool,
    pub(crate) reuse: Reuse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reuse {
    Never,
    Pure,
    /// The exact checked operation on these SSA operands already succeeded.
    Checked,
    /// In addition to success, require the same memory contents on every path.
    Read,
}

impl Instruction {
    pub(crate) fn legality(&self) -> Legality {
        let effects = self.effects();
        // Do not derive permission to discard update evidence from a callee's
        // effect summary. Construction and call sites belong to the inventory.
        let delete_if_unused = effects == EffectSet::default()
            && !matches!(
                self,
                Self::Call { .. }
                    | Self::MakeSourceFunction { .. }
                    | Self::MakeClosure { .. }
                    | Self::MakeFuture { .. }
            );
        let reuse = match self {
            Self::ReadAggregateField { .. }
            | Self::ReadAggregateIndex { .. }
            | Self::ReadCell { .. } => Reuse::Read,
            Self::Numeric { .. } | Self::Convert { .. } => Reuse::Checked,
            Self::Unary {
                op: UnaryOp::Neg, ..
            }
            | Self::Binary {
                op:
                    BinaryOp::Numeric(_)
                    | BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem,
                ..
            } if effects.may_trap => Reuse::Checked,
            Self::LoadConst {
                constant: Constant::Str(_),
                ..
            } => Reuse::Never,
            _ if delete_if_unused => Reuse::Pure,
            _ => Reuse::Never,
        };
        Legality {
            delete_if_unused,
            speculate: delete_if_unused && reuse == Reuse::Pure,
            reuse,
        }
    }

    pub fn effects(&self) -> EffectSet {
        match self {
            Self::Await { .. } => EffectSet {
                may_suspend: true,
                ..EffectSet::native_call()
            },
            Self::LoadConst { .. } | Self::Move { .. } => EffectSet::default(),
            Self::Convert { conversion, .. } => {
                let _ = conversion;
                // Runtime conversion validates the source numeric domain.
                EffectSet {
                    may_trap: true,
                    ..EffectSet::default()
                }
            }
            Self::Numeric { .. } => EffectSet {
                may_trap: true,
                ..EffectSet::default()
            },
            Self::Unary { op, operand, .. } => EffectSet {
                may_trap: matches!(op, UnaryOp::Neg)
                    && matches!(operand.ty, ValueType::I32 | ValueType::I64),
                ..EffectSet::default()
            },
            Self::Binary { op, lhs, .. } => {
                let heap_comparison = matches!(
                    op,
                    BinaryOp::Eq | BinaryOp::NotEq | BinaryOp::IdentityEq | BinaryOp::IdentityNotEq
                ) && lhs.ty == ValueType::HeapObject;
                EffectSet {
                    reads_aggregate: heap_comparison,
                    may_trap: matches!(op, BinaryOp::Numeric(_))
                        || heap_comparison
                        || (matches!(
                            op,
                            BinaryOp::Add
                                | BinaryOp::Sub
                                | BinaryOp::Mul
                                | BinaryOp::Div
                                | BinaryOp::Rem
                        ) && matches!(
                            lhs.ty,
                            ValueType::I32 | ValueType::I64 | ValueType::U64
                        )),
                    ..EffectSet::default()
                }
            }
            Self::LoadLocal { .. } => EffectSet::local_read(),
            Self::StoreLocal { .. } => EffectSet::local_write(),
            Self::LoadModule { .. } => EffectSet::module_read(),
            Self::StoreModule { .. } => EffectSet::module_write(),
            Self::Call { callee, .. } => callee.effects(),
            // The ordinary range owns a managed endpoint pair. Only
            // installation can prove a particular traversal needs none.
            Self::MakeRange { .. }
            | Self::MakeTuple { .. }
            | Self::MakeArray { .. }
            | Self::RepeatArray { .. }
            | Self::MakeFuture { .. }
            | Self::MakeSourceFunction { .. }
            | Self::MakeClosure { .. }
            | Self::MakeCell { .. }
            | Self::MakeInterface { .. }
            | Self::UpcastInterface { .. }
            | Self::MakeStruct { .. }
            | Self::MakeEnum { .. } => EffectSet::allocation(),

            Self::ReadAggregateField { .. }
            | Self::ReadCell { .. }
            | Self::ReadAggregateIndex { .. }
            | Self::TestEnumVariant { .. }
            | Self::ReadEnumPayload { .. } => EffectSet::aggregate_read(),
            Self::WriteAggregateField { .. } | Self::WriteAggregateIndex { .. } => {
                EffectSet::aggregate_write()
            }
            Self::WriteCell { .. } => EffectSet::aggregate_write(),
            // Even getters may enter native code with observable effects.
            Self::HostGetField { .. } | Self::HostSetField { .. } => EffectSet::native_call(),
        }
    }
}

impl Terminator {
    pub fn effects(&self) -> EffectSet {
        EffectSet {
            may_trap: matches!(self, Self::Unreachable),
            ..EffectSet::default()
        }
    }
}

impl CallTarget {
    pub fn effects(&self) -> EffectSet {
        match self {
            Self::Function(_) | Self::SourceFunction(_) | Self::Value(_) | Self::Closure { .. } => {
                EffectSet::call()
            }
            Self::InterfaceMethod(_) => EffectSet::runtime_call(),
            Self::Native(_) => EffectSet::native_call(),
            Self::RuntimePrimitive(intrinsic) => runtime_primitive_effects(*intrinsic),
            Self::RuntimeHelper(RuntimeHelper::DynamicCall) => EffectSet::runtime_call(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum RuntimeHelper {
    /// Non-executable placeholder for update canonicalization.
    DynamicCall,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Constant {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Str(String),
    Char(char),
}

impl Constant {
    pub(crate) fn aggregate_index(&self) -> Option<usize> {
        match *self {
            Self::I32(n) => usize::try_from(n).ok(),
            Self::I64(n) => usize::try_from(n).ok(),
            Self::U64(n) => usize::try_from(n).ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructFieldInit {
    pub slot: usize,
    pub value: MirValue,
}

pub type InstructionBuffer = Vec<Instruction>;

pub type ValueBuffer = SmallVec<[MirValue; 4]>;

// Keep this payload within the existing upcast variant's footprint.
// Wider initializers spill without expanding every MIR instruction.
pub type StructFieldInitBuffer = SmallVec<[StructFieldInit; 3]>;

/// Unlinked declaration contract. It cannot be encoded as an executable call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFunctionContract {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    pub params: Vec<ValueType>,
    pub return_type: ValueType,
}

mod references;
