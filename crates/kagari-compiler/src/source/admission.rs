//! Executable admission over an immutable checked source closure.

mod baseline;
pub(in crate::source) mod source_host;
mod source_registration;
#[cfg(test)]
mod tests;

use self::source_registration::ProviderEvidence;
use crate::{
    bytecode::symbols::Symbols,
    source::provenance::update::{self, SourceBody, SourceEvidence},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity, PackageId,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
    observe,
};
use kagari_core_image as core_image;
use kagari_exec::declarations::{
    NativeDeclaration, TypeDeclaration, collection::CollectionDemand, executable::ExecutableModule,
    host::HostFieldRef,
};
use kagari_hir::{collections::HashMap, imports::SourceUnit};
use kagari_sema::{
    analysis::error::AnalysisError,
    compile_input::{
        body::BodyKey,
        program::{CheckedSourceModule, SourceInputError},
    },
    program::{CheckedProgram, exports::ProgramExports},
};
use rpds::{HashTrieMapSync, VectorSync};
use std::{collections::BTreeSet, num::NonZeroUsize, ops::Deref, ptr, sync::Arc};

/// Failure to prepare checked source and independent provider evidence for lowering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionError {
    Cancelled,
    InvalidModule(&'static str),
    Preparation(AnalysisError),
    MissingHostSchema(DefinitionId),
    MissingNativeStorage(DefinitionId),
    MissingNativeEvidence(DefinitionId),
    Provenance(DefinitionReferenceError),
    InvalidBody { key: BodyKey, reason: &'static str },
}

impl AdmissionError {
    fn invalid_evidence(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            DefinitionReferenceError::LimitExceeded => {
                Self::InvalidModule("definition reference limit exceeded")
            }
            DefinitionReferenceError::InvalidContract => {
                Self::InvalidModule("definition reference or contract missing from checked scope")
            }
        }
    }
}

impl From<SourceInputError> for AdmissionError {
    fn from(error: SourceInputError) -> Self {
        match error {
            SourceInputError::Cancelled => Self::Cancelled,
            SourceInputError::Preparation(error) => Self::Preparation(error),
            SourceInputError::InvalidModule(reason) => Self::InvalidModule(reason),
            SourceInputError::InvalidBody { key, reason } => Self::InvalidBody { key, reason },
        }
    }
}

/// A checked source module paired with its admitted executable evidence.
pub struct CheckedModule<'a> {
    source: CheckedSourceModule<'a>,
    provider: Arc<ProviderEvidence>,
    provenance: SourceEvidence,
}

impl<'a> Deref for CheckedModule<'a> {
    type Target = CheckedSourceModule<'a>;

    fn deref(&self) -> &Self::Target {
        &self.source
    }
}

impl<'a> CheckedModule<'a> {
    pub(in crate::source) fn admit(
        source: CheckedSourceModule<'a>,
        program: &'a CheckedProgram,
        evidence: Option<&ExecutableModule>,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        let analysis = source.checked_analysis();
        if analysis.lowered.test
            && analysis.lowered.source.module_identity().package()
                != program.root().lowered.source.module_identity().package()
        {
            return Err(AdmissionError::InvalidModule("test dependency"));
        }
        for declaration in &source.headers().native_types {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            if evidence.is_none() && !declaration.fields.is_empty() && !declaration.is_host {
                return Err(AdmissionError::InvalidModule(
                    "Native interface fields have no executable adapters",
                ));
            }
        }
        let contains = program
            .definition_scope_from(analysis, cancel)
            .map_err(|_| AdmissionError::Cancelled)?;
        let provider = ProviderEvidence::admit(analysis, evidence, &contains, cancel)?;
        let provenance = update::collect(analysis, cancel)
            .and_then(|record| {
                record.visit_definition_ids(
                    &mut |id| {
                        if contains(id) {
                            Ok(())
                        } else {
                            Err(DefinitionReferenceError::InvalidContract)
                        }
                    },
                    cancel,
                )?;
                Ok(record)
            })
            .map_err(|error| match error {
                DefinitionReferenceError::Cancelled => AdmissionError::Cancelled,
                error => AdmissionError::Provenance(error),
            })?;
        Ok(Self {
            source,
            provider: Arc::new(provider),
            provenance,
        })
    }

    /// Admitted Host schemas owned by this module.
    pub fn registered_host_schemas(&self) -> &[TypeDeclaration] {
        &self.provider.host_schemas
    }

    /// Admitted executable Host field bindings, independent of source selections.
    pub fn registered_host_fields(&self) -> &[HostFieldRef] {
        &self.provider.host_fields
    }

    /// Looks up admitted Native evidence authored by this module.
    pub fn admitted_native_declaration(
        &self,
        declaration: &DefinitionId,
    ) -> Option<&NativeDeclaration> {
        self.provider.natives.get(declaration)
    }

    pub(in crate::source) fn admitted_natives(&self) -> impl Iterator<Item = &NativeDeclaration> {
        self.provider.natives.values()
    }

    pub(in crate::source) fn native_getter(&self, field: &DefinitionId) -> Option<&DefinitionId> {
        self.provider.getters.get(field)
    }

    pub(in crate::source) fn provenance(&self) -> &SourceEvidence {
        &self.provenance
    }
}

/// The SDK supplies optional packages for resolution. Offline image builds
/// supply every member and explicitly root the whole cohort for publication.
#[derive(Clone)]
pub(in crate::source) enum Platform {
    Available(BTreeSet<PackageId>),
    Image,
}

impl Platform {
    pub(in crate::source) fn includes(&self, module: &ModuleIdentity) -> bool {
        match self {
            Self::Available(packages) => packages.contains(module.package()),
            Self::Image => true,
        }
    }
}

/// Provider matches and initializer commitments paired with checked source.
/// No executable bodies or former source documents are retained.
#[derive(Clone)]
pub struct Baseline {
    platform: Platform,
    providers: Arc<HashMap<ModuleIdentity, Arc<ProviderEvidence>>>,
    statics: HashTrieMapSync<DefinitionId, StaticInput>,
    symbols: HashTrieMapSync<ModuleIdentity, Symbols>,
    // Only noncanonical names need a reverse index. Direct names resolve
    // through the checked namespace of the emitting definition.
    aliases: HashTrieMapSync<DefinitionId, VectorSync<(ModuleIdentity, String)>>,
}

#[derive(PartialEq, Eq)]
struct StaticInput {
    source: SourceBody,
    constants: Vec<String>,
}

/// A checked source closure with matched executable records and reload provenance.
/// Rust callbacks and runtime installation state are not inputs to admission.
pub struct CheckedCompilation<'a> {
    program: &'a CheckedProgram,
    successor: Option<Baseline>,
    modules: Vec<CheckedModule<'a>>,
    pub(in crate::source) platform: Platform,
    by_identity: HashMap<&'a ModuleIdentity, usize>,
    collection_demands: HashMap<usize, Vec<&'a CollectionDemand>>,
}

impl<'a> CheckedCompilation<'a> {
    /// Admits a program with the bundled Core and Alloc records only.
    /// Missing required provider evidence still causes an error.
    pub fn from_program(
        program: &'a CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        Self::from_program_with_provider_evidence(program, &[], cancel)
    }

    /// Matches provider evidence to the exact checked declaration owners.
    /// Duplicate or foreign providers, incompatible contracts, incomplete source
    /// facts and cancellation fail without publishing a partial compilation.
    pub fn from_program_with_provider_evidence(
        program: &'a CheckedProgram,
        evidence: &[(&ModuleIdentity, &ExecutableModule)],
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let core = core_image::evidence().map_err(AdmissionError::InvalidModule)?;
        let builtins = core.iter().filter_map(|record| {
            program
                .dependencies(&record.identity)
                .map(|_| (&record.identity, record))
        });
        Self::from_exact_provider_evidence(
            program,
            builtins.chain(evidence.iter().copied()),
            cancel,
        )
    }

    /// Compile the checked built-in image using its freshly sealed evidence, without
    /// consulting a previous build product during regeneration.
    #[doc(hidden)]
    pub fn from_core_image_source(
        program: &'a CheckedProgram,
        evidence: &[ExecutableModule],
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        Self::from_image_sources(program, evidence, &[], cancel)
    }

    /// Offline image generation with exact, separately sealed foundation and provider
    /// contracts. Unlike normal admission this never loads the bundled Core image.
    /// Every supplied record must belong to its cohort and to this checked closure.
    #[doc(hidden)]
    pub fn from_image_sources(
        program: &'a CheckedProgram,
        foundation: &[ExecutableModule],
        providers: &[ExecutableModule],
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        for (records, is_foundation, mismatch) in [
            (foundation, true, "non-core provider in core image source"),
            (providers, false, "core provider in non-core image source"),
        ] {
            for record in records {
                cancel.check().map_err(|_| AdmissionError::Cancelled)?;
                if core_image::owns(&record.identity) != is_foundation {
                    return Err(AdmissionError::InvalidModule(mismatch));
                }
            }
        }
        let mut admitted = Self::from_exact_provider_evidence(
            program,
            foundation
                .iter()
                .chain(providers)
                .map(|record| (&record.identity, record)),
            cancel,
        )?;
        admitted.platform = Platform::Image;
        Ok(admitted)
    }

    /// Admit against the caller's exact provider owners for this checked closure.
    /// No bundled image is loaded; each record must match its checked declaration.
    #[doc(hidden)]
    pub fn from_exact_provider_evidence<'e>(
        program: &'a CheckedProgram,
        evidence: impl IntoIterator<Item = (&'e ModuleIdentity, &'e ExecutableModule)>,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        Self::from_exact_provider_evidence_with_jobs(program, evidence, NonZeroUsize::MIN, cancel)
    }

    /// Admit the same exact inputs using this compilation's worker budget.
    #[doc(hidden)]
    pub fn from_exact_provider_evidence_with_jobs<'e>(
        program: &'a CheckedProgram,
        evidence: impl IntoIterator<Item = (&'e ModuleIdentity, &'e ExecutableModule)>,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let _stage = observe::span("compiler.admit");
        let mut providers = HashMap::default();
        for (owner, provider) in evidence {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            if program.dependencies(owner).is_none() {
                return Err(AdmissionError::InvalidModule(
                    "provider owner outside checked closure",
                ));
            }
            if providers.insert(owner, provider).is_some() {
                return Err(AdmissionError::InvalidModule("duplicate provider owner"));
            }
        }
        let sources = CheckedSourceModule::for_program_with_jobs(program, jobs, cancel)?;
        let mut modules = Vec::with_capacity(sources.len());
        let mut by_identity = HashMap::default();
        for source in sources {
            let identity = source.source().module_identity();
            if by_identity.insert(identity, modules.len()).is_some() {
                return Err(AdmissionError::InvalidModule(
                    "duplicate checked module identity",
                ));
            }
            modules.push(CheckedModule::admit(
                source,
                program,
                providers.get(identity).copied(),
                cancel,
            )?);
        }
        source_host::validate_schema_closure(&modules, |_| false, cancel)?;

        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        Ok(Self {
            program,
            successor: None,
            modules,
            platform: Platform::Available(BTreeSet::new()),
            by_identity,
            collection_demands: HashMap::default(),
        })
    }

    /// Identify bundled packages supplied for source resolution. Their checked
    /// contracts participate in admission like any other source. Only demanded
    /// modules enter the consumer executable. Image builds keep every owner.
    #[doc(hidden)]
    pub fn with_bundled_platform(mut self, packages: &BTreeSet<PackageId>) -> Self {
        self.platform = Platform::Available(packages.clone());
        self
    }

    /// Attach field conversions to their admitted record owners. Registrations
    /// outside this closure are unused. Dormant modules request no conversions
    /// until the scheduler activates them.
    pub fn with_collection_demands(
        mut self,
        demands: &'a [CollectionDemand],
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        self.collection_demands.clear();
        for demand in demands {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            if let Some(index) = self.module_index(demand.owner.module()) {
                self.collection_demands
                    .entry(index)
                    .or_default()
                    .push(demand);
            }
        }
        Ok(self)
    }

    pub(in crate::source) fn collection_demands(&self, index: usize) -> &[&CollectionDemand] {
        self.collection_demands
            .get(&index)
            .map_or(&[], Vec::as_slice)
    }

    pub(in crate::source) fn module_index(&self, identity: &ModuleIdentity) -> Option<usize> {
        self.by_identity.get(identity).copied()
    }

    /// Looks up a module only among the admitted members of this closure.
    pub fn module(&self, identity: &ModuleIdentity) -> Option<&CheckedModule<'a>> {
        self.modules.get(self.module_index(identity)?)
    }

    /// Rejects stale or foreign source units before using their local addresses.
    pub fn source_module(&self, unit: SourceUnit) -> Option<&CheckedModule<'a>> {
        let source = self.program.source_module(unit)?;
        self.module(source.lowered.source.module_identity())
    }

    /// A declaration inventory can only target this admitted snapshot.
    pub(in crate::source) fn admits(&self, program: &CheckedProgram) -> bool {
        ptr::eq(self.program, program)
    }

    pub(in crate::source) fn is_test(&self) -> bool {
        self.program.root().lowered.test
    }

    /// Returns the fixed root of this compilation.
    pub fn root(&self) -> &'a ModuleIdentity {
        self.program.root().lowered.source.module_identity()
    }

    /// Visits the admitted members in deterministic checked-program order.
    pub fn modules(&self) -> &[CheckedModule<'a>] {
        &self.modules
    }

    /// Returns direct edges for a member of this closure.
    pub fn dependencies(&self, module: &ModuleIdentity) -> Option<&'a [ModuleIdentity]> {
        self.program.dependencies(module)
    }

    /// Borrows the checked public bindings and the separately selected root entry point.
    pub fn exports(&self) -> &'a ProgramExports {
        self.program.exports()
    }
}
