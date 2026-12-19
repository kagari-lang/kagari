#[cfg(test)]
use crate::source::lower::instances::MirLoweringOptions;
use crate::source::{
    admission::{CheckedCompilation, CheckedModule},
    elaborate::ElaborationError,
    lower::{
        instances::state::InstanceState, interface_bridges::InterfaceBridges, layouts::Layouts,
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        ModuleIdentity,
        definition::{DefinitionId, DefinitionIdError},
        references::DefinitionReferenceError,
    },
};
use kagari_bytecode::evidence::Dispatch;
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionWitness,
    declarations::{NativeDeclaration, collection::CollectionDemand},
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, ModuleContract},
    layout::{EnumLayout, StructLayout},
    native_import::NativeImport,
    updates::{BodyClassification, DemandRequests, limits::UpdateError},
};
use kagari_hir::hir::ids::{ExprId, FunctionId, LocalId, PlaceId};
use kagari_mir::{
    function::{MirFunction, MirModule},
    verify::{MirVerificationError, MirVerificationErrorKind},
};
#[cfg(test)]
use kagari_mir::{passes::optimize, verify::VerifiedMirModule};
use kagari_sema::aggregates::{CatalogView, implementations::ImplementationSearchError};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use std::collections::{BTreeSet, HashMap};

mod abi;
mod completion;
mod debug;
mod expr;
mod finish;
mod function;
mod future;
mod host;
pub mod instances;
mod interface_bridges;
mod layouts;
mod lifecycle;
mod place;
mod state;
mod statics;
mod stmt;
mod support;
mod value_types;

#[derive(Debug)]
pub enum MirLoweringError {
    Verification(MirVerificationError),
    Elaboration(ElaborationError),
    Diagnostic(Box<Diagnostic>),
    Cancelled,
    /// Candidate or recursive requirement limits exhausted implementation selection.
    ImplementationSearchLimitExceeded,
    Identity(DefinitionReferenceError),
    Update(UpdateError),
    MissingTypedFunction(FunctionId),
    MissingExprType(ExprId),
    MissingLocalType(LocalId),
    UnresolvedExpr(ExprId),
    UnresolvedPlace(PlaceId),
    MissingBinding(&'static str),
    MissingHostDeclaration(DefinitionId),
    MissingHostPassingPolicy(DefinitionId),
    MissingCollectionOperation {
        demand: Box<CollectionDemand>,
        method: &'static str,
    },
    UnsupportedExpr(&'static str),
    UnsupportedStatement(&'static str),
    InvalidLoopControl,
}

impl MirLoweringError {
    pub(crate) fn diagnostic(diagnostic: Diagnostic) -> Self {
        Self::Diagnostic(Box::new(diagnostic))
    }
}

impl From<Cancelled> for MirLoweringError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<ElaborationError> for MirLoweringError {
    fn from(error: ElaborationError) -> Self {
        match error {
            ElaborationError::Cancelled => Self::Cancelled,
            error => Self::Elaboration(error),
        }
    }
}

impl From<ImplementationSearchError> for MirLoweringError {
    fn from(error: ImplementationSearchError) -> Self {
        match error {
            ImplementationSearchError::Cancelled => Self::Cancelled,
            ImplementationSearchError::LimitExceeded => Self::ImplementationSearchLimitExceeded,
        }
    }
}

impl From<MirVerificationError> for MirLoweringError {
    fn from(error: MirVerificationError) -> Self {
        verification_error(error)
    }
}

impl From<DefinitionIdError> for MirLoweringError {
    fn from(_: DefinitionIdError) -> Self {
        Self::Identity(DefinitionReferenceError::LimitExceeded)
    }
}

impl From<DefinitionReferenceError> for MirLoweringError {
    fn from(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            error => Self::Identity(error),
        }
    }
}

/// Immutable checked inputs shared by every module in one lowering operation.
///
/// The catalog must cover the complete checked dependency closure, including
/// caller-private generic arguments. Construct once and reuse for every step;
/// states are tied to the checked module that supplied their facts.
pub(crate) struct ModuleLoweringInputs<'a> {
    compilation: &'a CheckedCompilation<'a>,
    catalog: CatalogView<'a>,
    native_declarations: HashMap<DefinitionId, NativeDeclaration>,
}

impl<'a> ModuleLoweringInputs<'a> {
    pub fn new(
        compilation: &'a CheckedCompilation<'a>,
        cancel: &CancellationToken,
    ) -> Result<Self, MirLoweringError> {
        let catalog = compilation
            .module(compilation.root())
            .expect("checked root module")
            .environment()
            .aggregates()
            .scope(cancel)?;
        let mut native_declarations = HashMap::new();
        for module in compilation.modules() {
            let scoped = scope_module_catalog(module, compilation, &catalog, cancel)?;
            native_declarations.extend(
                abi::native_declarations(module, scoped.view())
                    .into_iter()
                    .map(|item| (item.declaration.clone(), item)),
            );
        }
        Ok(Self {
            native_declarations,
            compilation,
            catalog,
        })
    }

    pub fn catalog(&self) -> &CatalogView<'a> {
        &self.catalog
    }

    fn scope_module<'b>(
        &'b self,
        module: &'b CheckedModule<'_>,
        cancel: &CancellationToken,
    ) -> Result<ScopedCatalog<'b>, MirLoweringError> {
        scope_module_catalog(module, self.compilation, &self.catalog, cancel)
    }
}

// Reuse the root or the current module's row; other scopes are held only by
// the operation that needs the declaration environment.
enum ScopedCatalog<'a> {
    Borrowed(&'a CatalogView<'a>),
    Owned(CatalogView<'a>),
}

impl<'a> ScopedCatalog<'a> {
    fn view(&self) -> &CatalogView<'a> {
        match self {
            Self::Borrowed(catalog) => catalog,
            Self::Owned(catalog) => catalog,
        }
    }
}

fn scope_module_catalog<'a>(
    module: &'a CheckedModule<'_>,
    compilation: &CheckedCompilation<'_>,
    root: &'a CatalogView<'a>,
    cancel: &CancellationToken,
) -> Result<ScopedCatalog<'a>, MirLoweringError> {
    if module.source().module_identity() == compilation.root() {
        Ok(ScopedCatalog::Borrowed(root))
    } else {
        Ok(ScopedCatalog::Owned(
            module.environment().aggregates().scope(cancel)?,
        ))
    }
}

/// Retained, unoptimized lowering products for one output module.
///
/// Initialize once, process demand deltas with the current deterministic prefix
/// allowance, then move closed products into one candidate. Ordinary function IDs remain
/// stable; bridge wrappers receive candidate-local tail IDs. Processing errors
/// invalidate this state; discard it rather than attempting partial publication.
pub(crate) struct ModuleLowering<'a> {
    owner: &'a CheckedModule<'a>,
    instances: InstanceState,
    functions: Vec<MirFunction>,
    layouts: Layouts,
    bridges: InterfaceBridges,
    abi: ModuleContract,
    classifications: Vec<(ConcreteFunctionIdentity, BodyClassification)>,
    source_bodies: Vec<(DefinitionId, ConcreteFunctionIdentity)>,
    failed_in: Option<ModuleIdentity>,
    ready: bool,
}

/// Independent local admission charges and emitted-product prefix debits.
///
/// Generic admissions deliberately differ from products with nonempty identity
/// arguments. The program driver subtracts output debits in module order and
/// rechecks local charges against each resulting prefix allowance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModuleLoweringUsage {
    pub generic_admissions: usize,
    pub instruction_charges: usize,
    pub generic_products: usize,
    pub instructions: usize,
}

/// Borrowed append-only products for delta discovery, without a candidate clone.
///
/// Product slice indices remain stable across successful processing steps; ABI
/// function origins are derived in canonical order rather than append order. Bridge IDs
/// are tail-relative here, not module function IDs; their outgoing local targets
/// always index `functions`. Finishing the module assigns their final module IDs.
pub(crate) struct ModuleLoweringProducts<'a> {
    pub functions: &'a [MirFunction],
    pub bridge_functions: &'a [MirFunction],
    pub native_targets: &'a [NativeImport],
    pub interface_instances: &'a [InterfaceTableApplication],
    pub boxing_proofs: &'a [BoxingProofs],
    pub proof_owners: &'a BTreeSet<ModuleIdentity>,
    pub structures: &'a [StructLayout],
    pub enumerations: &'a [EnumLayout],
    pub abi: &'a ModuleContract,
    pub classifications: &'a [(ConcreteFunctionIdentity, BodyClassification)],
    pub source_bodies: &'a [(DefinitionId, ConcreteFunctionIdentity)],
}

/// Project a checked source module's declarations for source-independent products.
pub fn module_contract(
    module: &CheckedModule<'_>,
    cancel: &CancellationToken,
) -> Result<ModuleContract, MirLoweringError> {
    cancel.check().map_err(|_| MirLoweringError::Cancelled)?;
    let catalog = module.environment().aggregates().scope(cancel)?;
    let contract = abi::collect_module_abi(module, &catalog)?;
    cancel.check().map_err(|_| MirLoweringError::Cancelled)?;
    Ok(contract)
}

/// Checked boxing demands are distinct from proof-only table applications.
#[derive(Default)]
pub(crate) struct LoweringRequests {
    pub products: DemandRequests,
    pub imports: Vec<ConcreteFunctionIdentity>,
    pub dispatch: Vec<Dispatch>,
    pub boxes: Vec<InterfaceTableApplication>,
}

impl LoweringRequests {
    pub fn is_empty(&self) -> bool {
        self.products.is_empty()
            && self.boxes.is_empty()
            && self.imports.is_empty()
            && self.dispatch.is_empty()
    }
}

/// Owner-selected witnesses for a boxed application and its exact dynamic ancestors.
pub(crate) struct BoxingProofs {
    pub retained: bool,
    pub application: InterfaceTableApplication,
    pub witnesses: Vec<ConstructionWitness>,
}

/// Closed unoptimized products awaiting linked candidate assembly and verification.
pub(crate) struct FinishedModule {
    pub module: MirModule,
    pub boxing_proofs: Vec<BoxingProofs>,
    pub classifications: Vec<(ConcreteFunctionIdentity, BodyClassification)>,
    pub source_bodies: Vec<(DefinitionId, ConcreteFunctionIdentity)>,
}

#[cfg(test)]
pub(crate) fn optimize_module(
    module: VerifiedMirModule,
    options: &MirLoweringOptions,
) -> Result<VerifiedMirModule, MirLoweringError> {
    optimize(
        module,
        options.overflow,
        &options.optimization,
        &options.cancel,
    )
    .map(|result| result.module)
    .map_err(verification_error)
}

fn verification_error(error: MirVerificationError) -> MirLoweringError {
    match error.kind {
        MirVerificationErrorKind::Cancelled => MirLoweringError::Cancelled,
        MirVerificationErrorKind::Limit { resource, limit } => {
            let mut diagnostic =
                Diagnostic::error(DiagnosticKind::CompileLimitExceeded { resource, limit });
            diagnostic.span = error.span;
            MirLoweringError::diagnostic(diagnostic)
        }
        _ => MirLoweringError::Verification(error),
    }
}
