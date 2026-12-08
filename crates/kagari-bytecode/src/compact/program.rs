//! Editable compact products. Neither construction nor wire decoding verifies execution.

use crate::{compact::word::CompactOp, instruction::ConstantOperand, program::ModuleRef};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract,
    declarations::{TypeDeclaration, host::HostFieldRef},
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, ModuleContract},
    exports::ProgramExports,
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout},
    native_import::NativeImport,
    source::manifest::SourceManifest,
    statics::StaticDescriptor,
    updates::UpdateEvidence,
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// The program-wide module graph, body table, and source-free executable facts.
#[derive(Debug, Clone)]
pub struct CompactProgram {
    pub root: ModuleRef,
    pub modules: Vec<CompactModule>,
    /// Each `FunctionRef` indexes this table, independent of the calling module.
    pub functions: Vec<CompactFunction>,
    pub exports: ProgramExports,
    /// Executable debug documents and authored ranges. No source text is required.
    pub source_manifest: Option<SourceManifest>,
    pub update_evidence: UpdateEvidence,
}

#[derive(Debug, Clone)]
pub struct CompactModule {
    pub identity: ModuleIdentity,
    pub dependencies: Vec<ModuleRef>,
    pub contract: ModuleContract,
    pub external_types: Vec<TypeDeclaration>,
    pub structures: Vec<StructLayout>,
    pub enumerations: Vec<EnumLayout>,
    pub constants: Vec<TypedConstant>,
    pub statics: Vec<StaticDescriptor<FunctionRef>>,
    pub vtables: Vec<CompactVTable>,
    pub native_imports: Vec<NativeImport>,
    pub host_fields: Vec<HostFieldRef>,
}

/// An exact applied interface table and its targets in method order. A caller-local
/// entry for a foreign application carries no targets; verification resolves it to
/// the application's supplier table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactVTable {
    pub application: InterfaceTableApplication,
    pub targets: Vec<CompactTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactTarget {
    Function(FunctionRef),
    /// Index into the owning module's `native_imports`.
    Native(u16),
}

#[derive(Debug, Clone)]
pub struct CompactFunction {
    /// `declaration.module()` identifies the owning module and its local tables.
    pub identity: ConcreteFunctionIdentity,
    /// User parameters remain in source ABI order, including interleaved banks.
    /// Generated closure captures are declared by the leading `Capture*` words.
    pub signature: Signature,
    /// Exact local slot types; the outgoing window starts at the vector length.
    pub refs: Vec<SlotType>,
    pub scalars: Vec<SlotType>,
    pub max_out_refs: u16,
    pub max_out_scalars: u16,
    pub is_async: bool,
    /// Raw words, including prefixes and extensions.
    pub words: Vec<CompactOp>,
    pub switches: Vec<SwitchTable>,
    /// Body-local contracts addressed by `CallInterface` operands.
    pub interface_calls: Vec<InterfaceCallContract>,
    pub debug: FuncDebugInfo,
}

impl CompactFunction {
    /// Materialized user parameter counts `(refs, scalars)`.
    /// Uninhabited parameters and captured carriers occupy no user slots.
    /// Generated closures place the user parameters after each bank's capture prefix.
    pub fn param_counts(&self) -> (usize, usize) {
        let mut counts = (0, 0);
        for ty in &self.signature.params {
            if ty.is_never() {
                continue;
            }
            match SlotBank::for_value(ty) {
                SlotBank::Ref => counts.0 += 1,
                SlotBank::Scalar => counts.1 += 1,
            }
        }
        counts
    }
}

/// Local value or heap cell with its exact semantic value/payload type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SlotType {
    Value(Ty),
    Cell(Ty),
}

impl SlotType {
    pub fn semantic_type(&self) -> &Ty {
        match self {
            Self::Value(ty) | Self::Cell(ty) => ty,
        }
    }

    pub(super) fn array_element(&self) -> Option<&Ty> {
        match self {
            Self::Value(ty) if let TyKind::Array(element) = ty.kind() => Some(element),
            _ => None,
        }
    }

    pub fn bank(&self) -> SlotBank {
        match self {
            Self::Value(ty) => SlotBank::for_value(ty),
            Self::Cell(_) => SlotBank::Ref,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SlotBank {
    Ref,
    Scalar,
}

impl SlotBank {
    /// Classifies semantic values for the dual-bank frame ABI. Unit can occupy
    /// a scalar slot even though a Unit return has no destination. Non-builtin
    /// values (including boxed Option) are references: no unboxed niches are
    /// realized by this schema. Classification does not establish executability.
    pub fn for_value(ty: &Ty) -> Self {
        match ty.kind() {
            TyKind::Builtin(builtin) if *builtin != BuiltinType::String => Self::Scalar,
            _ => Self::Ref,
        }
    }
}

/// A constant whose exact builtin type is independent of its payload carrier.
/// Floating-point equality here preserves bits, not script equality.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TypedConstant {
    pub ty: BuiltinType,
    pub value: ConstantOperand,
}

impl TypedConstant {
    pub(super) fn string(&self) -> Option<&str> {
        match (&self.value, self.ty) {
            (ConstantOperand::Str(text), BuiltinType::String) => Some(text),
            _ => None,
        }
    }

    pub fn is_canonical(&self) -> bool {
        matches!(
            (&self.value, self.ty),
            (ConstantOperand::Unit, BuiltinType::Unit)
                | (ConstantOperand::Bool(_), BuiltinType::Bool)
                | (ConstantOperand::Char(_), BuiltinType::Char)
                | (ConstantOperand::Str(_), BuiltinType::String)
        ) || self.value.numeric_payload(self.ty).is_some()
    }
}

/// Offsets are in words, signed, and relative to the instruction start (the
/// prefix PC when wide), not to the next instruction or to a table position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchTable {
    pub cases: Vec<SwitchCase>,
    pub default: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchCase {
    pub choice: TypedConstant,
    pub offset: i32,
}

/// Diagnostic origins are required separately from optional watch information.
/// No derived parking or liveness information is part of this product.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FuncDebugInfo {
    /// Strictly increasing origin keys: instruction starts and `ForLoop`
    /// offset extensions (the taken back-edge polls). Extensions are not executable.
    pub origins: Vec<PcOrigin>,
    /// Empty when watch information is not retained.
    pub locals: Vec<DebugLocal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcOrigin {
    pub pc: u32,
    pub origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    Synthetic,
    Source {
        /// Index into `CompactProgram::source_manifest`'s documents.
        file: u32,
        /// Half-open byte span in that document; no source text is required.
        span: Range<u32>,
    },
}

/// A named local's half-open visibility interval in function word PCs.
/// Multiple intervals may describe a name that changes slots or goes out of scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugLocal {
    pub name: String,
    pub bank: SlotBank,
    pub slot: u16,
    pub pcs: Range<u32>,
}
