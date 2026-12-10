//! Bounded publication evidence, independent of source analysis and executable storage.
//!
//! Producers supply complete authored provenance, canonical static initializer facts,
//! pre-simplification canonical bodies, and checked selections. Executable verifiers must
//! reconcile these records with their own inventory and surviving instructions; wire
//! records never certify their own completeness. Import publications and retained
//! demands through one `DeclarationCorrespondence` before comparing them.

use crate::native_import::callables::NativeCallableApplication;

pub mod admission;
pub mod correspondence;
pub mod demands;
pub mod initializers;
pub mod limits;
mod references;
#[doc(hidden)]
pub mod wire;

use crate::{
    call_contracts::{
        construction::evidence::ConstructionWitness, interface::InterfaceCallContract,
    },
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication,
    },
    ids::FunctionRef,
    native_import::NativeImport,
    source::manifest::SourceManifest,
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_types::{callable::Signature, ty::Ty};
use serde::{Deserialize, Serialize};

/// Mandatory publication record. An empty record is valid only for an actually empty
/// installation, as established by `admission::validate_inventory`, not by a flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateEvidence {
    /// Compiler-captured complete source anchors. None forbids source attachment.
    /// Part of canonical executable identity even when the text package is stripped.
    pub source_manifest: Option<SourceManifest>,
    pub sources: Vec<SourceRecord>,
    pub bodies: Vec<BodyRecord>,
    pub initializers: Vec<StaticInitializer>,
    pub targets: Vec<CurrentTarget>,
    /// Complete checked selection relationships, including otherwise unused ones.
    pub selections: Vec<CallRequirement>,
}

/// Authored executable provenance and local static initializer facts.
/// For `static X = f(1 + 2)`, tokens retain `1`, `+`, `2` separately; inputs retain
/// f's resolved ID and checked constants/types, not f's implementation. The collector
/// omits whitespace/comments. Ordinary declarations leave generic/tokens/inputs/calls
/// empty; their bodies still identify all executable applications they authored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRecord {
    pub declaration: DefinitionId,

    pub tokens: Vec<SourceToken>,
    pub inputs: Vec<CanonicalOperand>,
    pub calls: Vec<CallRequirement>,
    pub bodies: Vec<ConcreteFunctionIdentity>,
}

/// Token kind belongs to the collector's stable token vocabulary; payload is exact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceToken {
    pub kind: u32,
    pub text: String,
}

/// Explicit checked classification; zero captures never imply a live named function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyClassification {
    Named(DefinitionId),
    Closure(ConcreteFunctionIdentity),
    Async(ConcreteFunctionIdentity),
    Resume(ConcreteFunctionIdentity),
    /// Source-local callable adapter; the application is its actual enclosing body.
    Adapter(ConcreteFunctionIdentity),
    StaticInitializer(DefinitionId),
    /// Module-owned protocol helper or intrinsic interface bridge, not an authored body.
    IntrinsicAdapter(ConcreteFunctionIdentity),
}

impl BodyClassification {
    /// Reconcile independent provenance with the structural entry role and its
    /// complete enclosing instance. Named placement authority is checked separately.
    pub fn matches_key(&self, identity: &ConcreteFunctionIdentity) -> bool {
        identity.valid_placement(identity.declaration.module())
            && match (self, identity.generated.as_deref()) {
                (
                    Self::Closure(parent),
                    Some(GeneratedEntry::Closure {
                        kind: ClosureKind::Sync,
                        ..
                    }),
                )
                | (
                    Self::Async(parent),
                    Some(GeneratedEntry::Closure {
                        kind: ClosureKind::AsyncFactory | ClosureKind::AsyncBlock,
                        ..
                    }),
                )
                | (Self::Resume(parent), Some(GeneratedEntry::AsyncResume { .. }))
                | (Self::Adapter(parent), Some(GeneratedEntry::CallableAdapter(_))) => {
                    identity.enclosing() == Some(parent)
                }
                (Self::StaticInitializer(declaration), None) => {
                    identity.initializes_static(declaration)
                }
                (Self::Named(id), Some(GeneratedEntry::RelocatedLocal { authored })) => {
                    id == authored
                }
                (Self::Named(_), None) => identity.named_declaration().is_some(),
                (
                    Self::IntrinsicAdapter(key),
                    Some(GeneratedEntry::ProtocolHelper(_) | GeneratedEntry::BridgeWrapper(_)),
                ) => key == identity,
                _ => false,
            }
    }
}

/// Canonical executable before optional simplification. `format` identifies the
/// producer's instruction vocabulary. Registers/blocks are locally numbered;
/// references to definitions and types must use typed operands, never raw slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyRecord {
    pub requirement: BodyRequirement,
    pub classification: BodyClassification,
    pub signature: Signature,
    pub captures: Vec<Ty>,
    pub format: u32,
    pub instructions: Vec<CanonicalInstruction>,
    /// Vocabulary and complete instruction record of the emitted executable, checked
    /// by independent backend extraction. Equal to the preserved fields when no
    /// simplification/lowering changes the canonical executable representation.
    pub actual_format: u32,
    pub actual_instructions: Vec<CanonicalInstruction>,
}

/// Historical body edges survive replacement without retaining executable leases.
/// Two versions of the same origin can contribute different requirement records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyRequirement {
    pub origin: ConcreteFunctionIdentity,
    pub calls: Vec<CallRequirement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalInstruction {
    pub opcode: u32,
    pub operands: Vec<CanonicalOperand>,
}

/// Literal bytes include their exact payload (including float bits). `Call` indexes
/// the owning record's checked calls. Slot-like integers are only local operands;
/// cross-body, native and declaration references must not be encoded as integers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanonicalOperand {
    Local(u32),
    Block(u32),
    Unsigned(u64),
    Signed(i64),
    Bytes(Vec<u8>),
    Declaration(DefinitionId),
    Type(Ty),
    Application(ConcreteFunctionIdentity),
    Call(u32),
    Table(InterfaceTableApplication),
}

/// Existing semantic contracts are the sole authority for application/witness types.
/// Interface coverage uses the candidate's checked selection catalog, not a recorded
/// finite target list that could silently omit a newly admissible implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallRequirement {
    Direct(ConcreteFunctionIdentity),
    Interface(Box<InterfaceCallContract>),
    /// Exact body origin, including the enclosing computation for generated entries.
    RetainedBody(ConcreteFunctionIdentity),
    Native(Box<NativeWitness>),
    Operation(Box<NativeCallableApplication>),
    Construction(Box<ConstructionWitness>),
    Layout(Ty),
    Unknown(UnknownReason),
}

/// The exact native entry and witnesses selected in one executable module.
/// `importer` is the placement of the import, not the supplier of the declaration.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativeWitness {
    pub importer: ModuleIdentity,
    pub import: NativeImport,
}

impl NativeWitness {
    pub fn new(importer: &ModuleIdentity, import: NativeImport) -> Self {
        Self {
            importer: importer.clone(),
            import,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnknownReason {
    FunctionValue,
    InterfaceDispatch,
    NativeReentry,
}

/// Independently inventoried static declaration whose local initializer is immutable.
/// Source facts and executable ownership live in `sources` and body classifications;
/// ordinary callees are not part of the initializer's owned computation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticInitializer {
    pub declaration: DefinitionId,
}

/// Placement is publication-local and is deliberately excluded from initializer body
/// equality. The referenced body owns its signature/binder/capture contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentTarget {
    pub application: ConcreteFunctionIdentity,
    pub body: ConcreteFunctionIdentity,
    pub module: u32,
    pub function: FunctionRef,
}

/// Monotonic union owned by the installation, never a candidate-supplied baseline.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DemandEnvelope {
    /// Exact body origins retained across publications.
    pub applications: Vec<ConcreteFunctionIdentity>,
    pub bodies: Vec<BodyRequirement>,
    pub requirements: Vec<CallRequirement>,
}

impl DemandEnvelope {
    pub fn is_empty(&self) -> bool {
        self.applications.is_empty() && self.bodies.is_empty() && self.requirements.is_empty()
    }
}

/// Missing candidate products found by the same walker used for admission. These
/// are requests, never proof or permission to execute. The compiler applies a batch
/// using its existing planner, then expands/revalidates again with the same budget.
/// Import the envelope/candidate into one correspondence scope before expansion;
/// these records support the existing importer for the return trip to compiler IDs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DemandRequests {
    /// Script targets or application-only native dependencies.
    pub functions: Vec<ConcreteFunctionIdentity>,
    /// Exact native witnesses to reproduce under their recorded importer.
    pub native_witnesses: Vec<NativeWitness>,

    pub constructions: Vec<InterfaceTableApplication>,
    pub layouts: Vec<Ty>,
}

impl DemandRequests {
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
            && self.native_witnesses.is_empty()
            && self.constructions.is_empty()
            && self.layouts.is_empty()
    }
}

#[cfg(test)]
mod tests;
