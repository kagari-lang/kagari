//! MIR-only capture and planning for current and retained applications.
//! Executable publication uses the closed Compact graph, never this inventory.

use crate::native_import::callables::NativeCallableApplication;

pub mod admission;
pub mod demands;
mod references;
mod shape;

use crate::{
    abi::representation::ValueType,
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
use kagari_base::{
    cancellation::Cancelled,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, substitution::TypeTransformError},
};
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt, iter};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Cancelled,
    LimitExceeded,
    InvalidEvidence,
    Identity(DefinitionReferenceError),
    MissingBody(ConcreteFunctionIdentity),
    MissingTarget(ConcreteFunctionIdentity),
    /// No exact registered/verified native application was supplied by the caller.
    MissingNative(ConcreteFunctionIdentity),

    MissingCoverage,
    InitializerChange {
        declaration: DefinitionId,
    },
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "update evidence: {self:?}")
    }
}

impl Error for UpdateError {}

impl From<DefinitionReferenceError> for UpdateError {
    fn from(value: DefinitionReferenceError) -> Self {
        match value {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            DefinitionReferenceError::LimitExceeded => Self::LimitExceeded,
            other => Self::Identity(other),
        }
    }
}

impl From<TypeTransformError> for UpdateError {
    fn from(value: TypeTransformError) -> Self {
        match value {
            TypeTransformError::Cancelled => Self::Cancelled,
            TypeTransformError::LimitExceeded => Self::LimitExceeded,
            TypeTransformError::InvalidContract => Self::InvalidEvidence,
        }
    }
}

impl From<Cancelled> for UpdateError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

/// Executable inventory plus the optional publication contract. The verifier
/// derives bodies and targets even for images that cannot be updated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateEvidence {
    /// Presence of the reload section. An explicit empty section opts in
    /// when there are no cells or additional demands.
    pub reloadable: bool,
    /// Optional diagnostic attachment.
    pub source_manifest: Option<SourceManifest>,
    pub sources: Vec<SourceRecord>,
    pub bodies: Vec<BodyRecord>,
    pub initializers: Vec<StaticInitializer>,
    pub targets: Vec<CurrentTarget>,
    /// Additional concrete applications required independently of current calls.
    /// Each must exist in the checked product.
    pub selections: Vec<CallRequirement>,
}

impl UpdateEvidence {
    /// Enumerate the complete preoptimization inventory, including selections
    /// retained after the last body that needed them has disappeared.
    pub fn preserved_calls(&self) -> impl Iterator<Item = &CallRequirement> {
        self.bodies
            .iter()
            .flat_map(|body| &body.requirement.calls)
            .chain(self.sources.iter().flat_map(|source| &source.calls))
            .chain(&self.selections)
    }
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

/// Exact executable contract. Keep pre-optimization calls in the requirement
/// even when a simplification removes their instructions from the emitted body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyRecord {
    pub requirement: BodyRequirement,
    pub classification: BodyClassification,
    pub signature: Signature,
    pub captures: Vec<Ty>,
    /// Present exactly for static recipes and their lexical generated children.
    pub initializer_code: Option<InitializerCode>,
    /// The backend independently reconciles this vocabulary and instruction stream.
    pub actual_format: u32,
    pub actual_instructions: Vec<CanonicalInstruction>,
}

/// Recipe-local executable before optional simplification. Cross-body references
/// use typed operands while registers and blocks have local numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitializerCode {
    pub format: u32,
    pub instructions: Vec<CanonicalInstruction>,
}

impl BodyRecord {
    /// Include generated children of the recipe, excluding ordinary callees.
    pub fn belongs_to_initializer(&self) -> bool {
        self.requirement
            .origin
            .enclosing_declaration()
            .is_some_and(|id| id.kind() == Some(DefinitionKind::Static))
    }

    /// Compare the callable identity, lexical role and checked value contract
    /// that lowering and executable projection must preserve.
    pub fn same_contract(&self, other: &Self) -> bool {
        self.requirement.origin == other.requirement.origin
            && self.classification == other.classification
            && self.signature == other.signature
            && self.captures == other.captures
    }

    pub(super) fn instruction_streams(&self) -> impl Iterator<Item = &[CanonicalInstruction]> {
        self.initializer_code
            .iter()
            .map(|code| code.instructions.as_slice())
            .chain(iter::once(self.actual_instructions.as_slice()))
    }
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
    Representation(ValueType),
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
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    /// Concrete obligations in first-publication order. Exact lexical edges
    /// are checked locally and never pin a historical body graph.
    pub requirements: Vec<CallRequirement>,
}

impl DemandEnvelope {
    pub fn is_empty(&self) -> bool {
        self.requirements.is_empty()
    }
}

/// Missing candidate products found by the same walker used for admission. These
/// are requests, never proof or permission to execute. The compiler applies a batch
/// using its existing planner, then checks the resulting products again.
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
