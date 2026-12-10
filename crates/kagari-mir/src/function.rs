use crate::{
    debug::MirFunctionDebugMetadata,
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{
        CallTarget, ConstructionTarget, Instruction, InstructionBuffer, MirValue, Terminator,
    },
};
use kagari_base::{identity::ModuleIdentity, span::Span};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    call_contracts::evidence::EvidenceRef,
    declarations::TypeDeclaration,
    effects::EffectSet,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, ModuleContract},
    layout::{EnumLayout, StructLayout},
    native_import::{NativeImport, callables::NativeCallableApplication},
    slots::SemanticSlots,
    statics::StaticDescriptor,
};
use kagari_types::ty::{NominalTy, Ty};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    fmt, iter,
};

pub(crate) mod dominance;
pub mod uses;

/// Editable MIR facts without executable verification evidence.
///
/// Definition names do not prove that their declarations exist. Verify the
/// enclosing program to authenticate imports against its dependency graph.
#[derive(Debug, Clone)]
pub struct MirModule {
    /// Concrete native entry contracts invoked without a script body, including
    /// interface slots and dependencies selected by another native entry.
    pub native_targets: Vec<NativeImport>,
    /// Concrete interface demands, including inherited views that need no
    /// source allocation instruction of their own.
    pub interface_instances: Vec<InterfaceTableApplication>,
    /// Carried external schemas, including owners of Host field operands.
    /// Linked verification authenticates each schema against its provider.
    pub external_types: Vec<TypeDeclaration>,
    pub dependencies: Vec<ModuleIdentity>,
    pub structures: Vec<StructLayout>,
    pub enumerations: Vec<EnumLayout>,
    pub identity: ModuleIdentity,
    pub source_name: String,
    pub module_slots: ModuleSlotBuffer,
    pub abi: ModuleContract,
    pub functions: FunctionBuffer,
}

#[derive(Debug, Clone)]
pub struct MirFunction {
    pub semantic: SemanticSlots,
    pub carriers: MirCarriers,
    pub id: InstanceId,
    pub instance: ConcreteFunctionIdentity,
    pub name: String,
    pub params: ParameterBuffer,
    pub return_type: ValueType,
    pub locals: LocalBuffer,
    pub temps: TempBuffer,
    pub blocks: BlockBuffer,
    pub entry: BlockId,
    pub effects: EffectSet,
    pub debug: MirFunctionDebugMetadata,
}

/// Exceptional MIR storage forms. Ordinary values use their concrete `Ty`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MirCarrier {
    /// An internal shared cell whose stored value has the slot's semantic type.
    Cell,
}

/// Sparse carrier tags over the function's existing semantic slot types.
#[derive(Debug, Clone, Default)]
pub struct MirCarriers {
    pub locals: BTreeMap<usize, MirCarrier>,
    pub registers: BTreeMap<usize, MirCarrier>,
}

/// Exact semantic type of a concrete MIR slot, independent of its ABI width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MirTy<'a> {
    Value(&'a Ty),
    Cell(&'a Ty),
}

impl<'a> MirTy<'a> {
    pub fn new(ty: &'a Ty, carrier: Option<MirCarrier>) -> Self {
        match carrier {
            None => Self::Value(ty),
            Some(MirCarrier::Cell) => Self::Cell(ty),
        }
    }

    pub fn representation(self) -> ValueType {
        match self {
            Self::Value(ty) => semantic_representation(ty),
            Self::Cell(_) => ValueType::HeapObject,
        }
    }
}

impl MirFunction {
    pub fn local_type(&self, slot: LocalId) -> Option<MirTy<'_>> {
        let index = slot.index();
        Some(MirTy::new(
            self.semantic.locals.get(&index)?,
            self.carriers.locals.get(&index).copied(),
        ))
    }

    pub fn temp_type(&self, slot: TempId) -> Option<MirTy<'_>> {
        let index = slot.index();
        Some(MirTy::new(
            self.semantic.registers.get(&index)?,
            self.carriers.registers.get(&index).copied(),
        ))
    }

    /// Canonical logical point order: entry block first, then block ID order.
    /// Requires the valid entry guaranteed by MIR verification.
    pub fn emission_order(&self) -> impl Iterator<Item = (usize, &BasicBlock)> {
        iter::once((self.entry.index(), &self.blocks[self.entry.index()])).chain(
            self.blocks
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != self.entry.index()),
        )
    }

    /// Conservative GC roots for the entire function lifetime. Slot liveness
    /// can narrow these sets later without changing the value representation.
    pub fn root_slots(&self) -> (Vec<LocalId>, Vec<TempId>) {
        let locals = self
            .locals
            .iter()
            .enumerate()
            .filter(|(_, local)| local.ty.may_contain_gc_reference())
            .map(|(index, _)| LocalId::new(index))
            .collect();
        let temps = self
            .temps
            .iter()
            .enumerate()
            .filter(|(_, temp)| temp.ty.may_contain_gc_reference())
            .map(|(index, _)| TempId::new(index))
            .collect();
        (locals, temps)
    }
}

impl fmt::Display for MirFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "fn {:?} @{} -> {:?} (entry bb{}):",
            self.name,
            self.id.index(),
            self.return_type,
            self.entry.index()
        )?;
        for (index, block) in self.blocks.iter().enumerate() {
            if block.parameters.is_empty() {
                writeln!(f, "  bb{index}:")?;
            } else {
                writeln!(f, "  bb{index}{:?}:", block.parameters)?;
            }
            for instruction in &block.instructions {
                writeln!(f, "    {instruction:?}")?;
            }
            match &block.terminator {
                Some(terminator) if block.edge_arguments.iter().any(|args| !args.is_empty()) => {
                    writeln!(f, "    {terminator:?} {:?}", block.edge_arguments)?;
                }
                Some(terminator) => writeln!(f, "    {terminator:?}")?,
                None => writeln!(f, "    <missing terminator>")?,
            }
        }
        Ok(())
    }
}

impl MirModule {
    pub fn selected_callables(&self) -> impl Iterator<Item = &NativeCallableApplication> {
        self.native_applications()
            .flat_map(|import| import.callables.iter().map(EvidenceRef::Operation))
            .flat_map(EvidenceRef::operations)
            .chain(
                self.functions
                    .iter()
                    .flat_map(|function| &function.blocks)
                    .flat_map(|block| &block.instructions)
                    .filter(|instruction| {
                        !matches!(
                            instruction,
                            Instruction::Call {
                                callee: CallTarget::Native(_),
                                ..
                            }
                        )
                    })
                    .flat_map(Instruction::selected_callables),
            )
    }

    /// Distinct checked imports in this module, in first occurrence order.
    pub fn native_applications(&self) -> impl Iterator<Item = &NativeImport> {
        let mut seen = HashSet::new();
        self.native_targets
            .iter()
            .chain(
                self.functions
                    .iter()
                    .flat_map(|function| &function.blocks)
                    .flat_map(|block| &block.instructions)
                    .filter_map(|instruction| match instruction {
                        Instruction::Call {
                            callee: CallTarget::Native(import),
                            ..
                        } => Some(import.as_ref()),
                        _ => None,
                    }),
            )
            .filter(move |import| seen.insert(*import))
    }
}

impl Instruction {
    /// Walk every selected operation, including nested construction evidence.
    /// This is shared by whole-module verification and per-body use discovery.
    pub fn selected_callables(&self) -> impl Iterator<Item = &NativeCallableApplication> {
        let (operations, constructions) = match self {
            Self::Call {
                callee: CallTarget::Native(import),
                ..
            } => (import.callables.as_slice(), [].as_slice()),
            Self::Call {
                callee: CallTarget::InterfaceMethod(call),
                ..
            } => (call.operations.as_slice(), call.constructions.as_slice()),
            Self::MakeInterface {
                target:
                    ConstructionTarget::Declared {
                        operations,
                        constructions,
                        ..
                    },
                ..
            } => (operations.as_slice(), constructions.as_slice()),
            _ => ([].as_slice(), [].as_slice()),
        };
        operations
            .iter()
            .map(EvidenceRef::Operation)
            .chain(constructions.iter().map(EvidenceRef::Construction))
            .flat_map(EvidenceRef::operations)
    }
}

impl MirModule {
    pub fn structure(&self, instance: &NominalTy) -> Option<Cow<'_, StructLayout>> {
        if !instance.arguments.iter().all(Ty::is_concrete) {
            return None;
        }
        self.structures
            .iter()
            .find(|layout| {
                layout.declaration == instance.declaration && layout.arguments == instance.arguments
            })
            .map(Cow::Borrowed)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirParameter {
    pub name: String,
    pub ty: ValueType,
    pub local: LocalId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirLocal {
    pub name: String,
    pub ty: ValueType,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirTemp {
    pub ty: ValueType,
}

#[derive(Debug, Clone)]
pub struct BasicBlock {
    /// Values defined at entry, in the same order as every incoming edge's arguments.
    pub parameters: Vec<MirValue>,
    /// Arguments in terminator successor order: jump or then, followed by else.
    /// A missing successor has no arguments.
    pub edge_arguments: [Vec<MirValue>; 2],
    pub instructions: InstructionBuffer,
    pub instruction_spans: SourceSpanBuffer,
    pub instruction_scopes: Vec<usize>,
    pub terminator: Option<Terminator>,
    pub terminator_span: Option<Span>,
    pub terminator_scope: Option<usize>,
}

pub type FunctionBuffer = Vec<MirFunction>;

pub type ParameterBuffer = Vec<MirParameter>;

pub type LocalBuffer = Vec<MirLocal>;

pub type ModuleSlotBuffer = Vec<StaticDescriptor<InstanceId>>;

pub type TempBuffer = Vec<MirTemp>;

pub type BlockBuffer = Vec<BasicBlock>;

pub type SourceSpanBuffer = Vec<Span>;

mod references;
