//! Editable compact products. Neither construction nor wire decoding verifies execution.

pub mod contract;
pub mod sections;
pub mod types;

use self::{
    contract::{BodyRole, Call, Export, HostField, Layout, Native, Row, Static, Table, View},
    sections::{Diagnostics, Item, Reload},
};
use crate::word::{CompactOp, EncodeError};
use kagari_base::identity::{ModuleIdentity, PackageId};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
};
use kagari_types::{
    arithmetic::OverflowPolicy, callable::Signature, scalar::BuiltinType, ty::Ty,
    visibility::Visibility,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    mem,
    ops::Range,
    sync::Arc,
};

/// Assign module-local constant slots in first-use order for emission and rewrites.
#[derive(Default)]
pub struct ConstantPool {
    values: Vec<TypedConstant>,
    ids: HashMap<TypedConstant, u32>,
}

impl ConstantPool {
    pub fn insert(&mut self, value: TypedConstant) -> Result<u32, EncodeError> {
        if let Some(&id) = self.ids.get(&value) {
            return Ok(id);
        }
        if self.values.len() >= u32::MAX as usize {
            return Err(EncodeError::CompileLimitExceeded {
                resource: "compact constant count",
                min: 0,
                limit: u32::MAX as usize - 1,
            });
        }
        let id = self.values.len() as u32;
        self.ids.insert(value.clone(), id);
        self.values.push(value);
        Ok(id)
    }

    pub fn finish(self) -> Vec<TypedConstant> {
        self.values
    }
}

/// A module index in one verified executable graph.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModuleRef(u32);

impl ModuleRef {
    pub fn new(index: usize) -> Self {
        Self(index as u32)
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// The program-wide module graph, body table, and source-free executable facts.
#[derive(Debug, Clone)]
pub struct CompactProgram {
    /// The entire executable graph uses one resolved arithmetic policy.
    pub overflow: OverflowPolicy,
    pub root: ModuleRef,
    pub modules: Vec<CompactModule>,
    /// Each `FunctionRef` indexes this table, independent of the calling module.
    pub functions: Vec<CompactFunction>,
    pub entry: Option<FunctionRef>,
    /// Optional debug documents for source ranges. No source text is required.
    pub source_manifest: Option<Diagnostics>,
    pub reflection: Option<Vec<Item>>,
    pub reload: Option<Reload>,
}

impl CompactProgram {
    /// Locate a raw definition row. The enclosing graph verifies its identity and access.
    pub fn layout_definition(&self, row: Row) -> Option<&Layout> {
        self.modules
            .get(row.owner.index())?
            .layouts
            .get(row.index as usize)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactModule {
    pub identity: ModuleIdentity,
    /// F4 directory owner when a local name encodes a separate installed
    /// binding namespace. Ordinary modules use their identity's package.
    pub realization_of: Option<PackageId>,
    pub dependencies: Vec<ModuleRef>,
    pub layouts: Vec<Layout>,
    pub interfaces: Vec<View>,
    pub exports: Vec<Export>,
    /// Struct and enum operand types in module-local instruction index order.
    /// Each names its single definition in the graph's layout directory.
    pub structures: Vec<Ty>,
    pub enumerations: Vec<Ty>,
    pub constants: Vec<TypedConstant>,
    pub statics: Vec<Static>,
    pub vtables: Vec<CompactVTable>,
    pub native_imports: Vec<Native>,
    pub host_fields: Vec<HostField>,
}

impl CompactModule {
    /// The package for access checks and delivery, independent of B2 binding.
    pub fn package(&self) -> &PackageId {
        self.realization_of
            .as_ref()
            .unwrap_or_else(|| self.identity.package())
    }
}

/// A local definition or a direct reference to a visible definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactVTable {
    Definition(Table),
    Alias(Row),
}

impl CompactVTable {
    pub fn definition(&self) -> Option<&Table> {
        match self {
            Self::Definition(table) => Some(table),
            Self::Alias(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompactTarget {
    Function(FunctionRef),
    Native(Row),
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    pub access: Visibility,
    pub role: BodyRole,
    /// Raw words, including prefixes and extensions.
    pub words: Vec<CompactOp>,
    pub switches: Vec<SwitchTable>,
    /// Body-local contracts addressed by `CallInterface` operands.
    pub interface_calls: Vec<Call>,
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

/// A constant whose exact builtin type is independent of its payload carrier.
/// Floating-point equality here preserves bits, not script equality.
/// Bit-exact payload in the executable constant table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ConstantOperand {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Str(Arc<str>),
    Char(char),
}

impl ConstantOperand {
    /// Admit canonical numeric constants against their complete semantic width.
    /// Float payloads are preserved bit-for-bit, including NaNs and signed zero.
    pub fn numeric_payload(&self, ty: BuiltinType) -> Option<u64> {
        let (number, bits) = match (self, ty) {
            (Self::F32(value), BuiltinType::F32) => return Some(u64::from(value.to_bits())),
            (Self::F64(value), BuiltinType::F64) => return Some(value.to_bits()),
            (Self::I32(value), BuiltinType::I8 | BuiltinType::I16 | BuiltinType::I32) => {
                (i128::from(*value), *value as i64 as u64)
            }
            (
                Self::I64(value),
                BuiltinType::I64 | BuiltinType::U8 | BuiltinType::U16 | BuiltinType::U32,
            ) => (i128::from(*value), *value as u64),
            (Self::U64(value), BuiltinType::U64) => (i128::from(*value), *value),
            _ => return None,
        };
        let (min, max) = ty.integer_bounds()?;
        (min..=max).contains(&number).then_some(bits)
    }
}

// Constant-table identity is representation equality, not script equality:
// retain NaN payloads and distinguish signed zero during pooling and validation.
impl PartialEq for ConstantOperand {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unit, Self::Unit) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::I32(a), Self::I32(b)) => a == b,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::U64(a), Self::U64(b)) => a == b,
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Char(a), Self::Char(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for ConstantOperand {}

impl Hash for ConstantOperand {
    fn hash<H: Hasher>(&self, state: &mut H) {
        mem::discriminant(self).hash(state);
        match self {
            Self::Unit => {}
            Self::Bool(value) => value.hash(state),
            Self::I32(value) => value.hash(state),
            Self::I64(value) => value.hash(state),
            Self::U64(value) => value.hash(state),
            Self::F32(value) => value.to_bits().hash(state),
            Self::F64(value) => value.to_bits().hash(state),
            Self::Str(value) => value.hash(state),
            Self::Char(value) => value.hash(state),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TypedConstant {
    pub ty: BuiltinType,
    pub value: ConstantOperand,
}

impl TypedConstant {
    /// Return the canonical scalar carrier, excluding strings and invalid pairs.
    pub fn scalar_bits(&self) -> Option<u64> {
        match (&self.value, self.ty) {
            (ConstantOperand::Unit, BuiltinType::Unit) => Some(0),
            (ConstantOperand::Bool(value), BuiltinType::Bool) => Some(u64::from(*value)),
            (ConstantOperand::Char(value), BuiltinType::Char) => Some(u64::from(u32::from(*value))),
            _ => self.value.numeric_payload(self.ty),
        }
    }

    pub(super) fn string(&self) -> Option<&str> {
        match (&self.value, self.ty) {
            (ConstantOperand::Str(text), BuiltinType::String) => Some(text),
            _ => None,
        }
    }

    pub fn is_canonical(&self) -> bool {
        self.string().is_some() || self.scalar_bits().is_some()
    }
}

/// Offsets are in words, signed, and relative to the instruction start (the
/// prefix PC when wide), not to the next instruction or to a table position.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SwitchTable {
    pub cases: Vec<SwitchCase>,
    pub default: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SwitchCase {
    pub choice: TypedConstant,
    pub offset: i32,
}

/// Sparse diagnostic origins and optional watch information.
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

/// Declaration category reported by an F6 Watch, not proof of storage ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalKind {
    Local,
    Parameter,
    Capture,
}

/// A named local's half-open visibility interval in function word PCs.
/// Multiple intervals may describe a name that changes slots or goes out of scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugLocal {
    pub name: String,
    pub bank: SlotBank,
    pub slot: u16,
    pub pcs: Range<u32>,
    pub kind: LocalKind,
    /// Declared writeability, not permission to edit the slot.
    pub mutable: bool,
    /// Lexical parent links to the root; zero for parameters and captures.
    pub depth: u32,
}
