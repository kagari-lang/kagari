//! Publication-only admission and metadata-only installation demand history.
pub(crate) mod coverage;
mod proofs;

use crate::{
    module::{ExecutableModule, ModuleKey, VerifiedProgram},
    reload::{ReloadValidationError, contracts, updates::coverage::CoverageFacts},
};
use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
use kagari_common::cancellation::CancellationToken;
use kagari_common::identity::references::DefinitionReferenceError;
use kagari_contract::{
    types::{
        ConcreteFunctionIdentity,
        named::{NamedContract, NamedDeclaration, correspondence::DeclarationCorrespondence},
    },
    updates::{
        DemandEnvelope, UpdateEvidence,
        correspondence::import_verified_evidence,
        demands::{Coverage, check_coverage, publication_demands, union_demands},
        initializers::compare_initializers,
        limits::{Budget, UpdateError},
    },
};
use std::{collections::HashSet, sync::Arc};

/// Admission is tied to one immutable baseline and its already checked candidate.
/// It travels with `PreparedReload`, never through a serialized candidate record.
#[derive(Debug)]
pub(crate) struct ReloadAdmission {
    pub(crate) baseline: ModuleKey,
    pub(crate) demands: Arc<RetainedDemands>,
}

/// Immutable installation history without code, frames, values or executable leases.
/// Each published descriptor owns its cumulative snapshot. A staged candidate owns
/// a separate prospective snapshot; abandoning it cannot change the current one.
#[derive(Debug, Clone)]
pub struct RetainedDemands {
    metadata: DemandEnvelope,
    headers: Vec<NamedDeclaration>,
}

impl RetainedDemands {
    /// All historically published body requirements in an explicit comparison scope.
    /// Source compilation must import these with `implementation_headers()` through
    /// checked declaration correspondence; comparison IDs are not source placements.
    pub fn metadata(&self) -> &DemandEnvelope {
        &self.metadata
    }

    /// Semantic impl owners needed to import the retained scoped requirements.
    /// Nominal and ordinary callable paths retain their existing portable identity.
    pub fn implementation_headers(&self) -> &[NamedDeclaration] {
        &self.headers
    }

    /// Build bounded initial history from independently verified code. No Runtime,
    /// selected frame or local installation identity participates in these facts.
    pub fn initial(
        program: &VerifiedProgram,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, ReloadValidationError> {
        program.initial_demands(cancel)
    }

    pub(crate) fn prepare_initial(
        program: &VerifiedProgram,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, ReloadValidationError> {
        let mut correspondence = DeclarationCorrespondence::new();
        let headers = headers(program);
        let result = (|| {
            let mut budget = Budget::new(Default::default(), cancel)?;
            let evidence = import_verified_evidence(
                &mut correspondence,
                program.update_evidence(),
                &headers,
                &mut budget,
            )?;
            let imported_headers =
                correspondence.import(&headers, headers.iter().cloned(), cancel)?;
            let demands = publication_demands(&evidence, &mut budget)?;
            let demands = union_demands(&DemandEnvelope::default(), &demands, &mut budget)?;
            finish(demands, imported_headers, cancel)
        })();
        result.map_err(admission_error)
    }
}

/// Prepare the next snapshot using the installation's history, never candidate history.
/// The caller must first validate old declaration/public contracts and candidate code.
pub(crate) fn prepare(
    previous: &ExecutableModule,
    candidate: &VerifiedProgram,
) -> Result<Arc<RetainedDemands>, ReloadValidationError> {
    prepare_history(
        previous.verified_program(),
        previous.retained_demands(),
        candidate,
        &CancellationToken::default(),
    )
}

pub(crate) fn prepare_history(
    previous: &VerifiedProgram,
    history: &RetainedDemands,
    candidate: &VerifiedProgram,
    cancel: &CancellationToken,
) -> Result<Arc<RetainedDemands>, ReloadValidationError> {
    prepare_records(
        previous,
        history,
        Candidate {
            evidence: candidate.update_evidence(),
            coverage: candidate.update_coverage(),
            headers: headers(candidate),
        },
        cancel,
    )
}

pub(super) fn validate_bytecode(
    previous: &ExecutableModule,
    candidate: &VerifiedBytecodeProgram,
) -> Result<(), ReloadValidationError> {
    let coverage =
        CoverageFacts::from_checked(candidate.update_coverage(), &candidate.program().modules);
    prepare_records(
        previous.verified_program(),
        previous.retained_demands(),
        Candidate {
            evidence: &candidate.program().update_evidence,
            coverage: &coverage,
            headers: contracts::inventory(&candidate.program().modules)
                .filter(|record| matches!(record.contract, NamedContract::Implementation(_)))
                .collect(),
        },
        &CancellationToken::default(),
    )
    .map(|_| ())
}

struct Candidate<'a> {
    evidence: &'a UpdateEvidence,
    coverage: &'a CoverageFacts,
    headers: Vec<NamedDeclaration>,
}

fn prepare_records(
    old_program: &VerifiedProgram,
    retained: &RetainedDemands,
    candidate: Candidate<'_>,
    cancel: &CancellationToken,
) -> Result<Arc<RetainedDemands>, ReloadValidationError> {
    let mut correspondence = DeclarationCorrespondence::new();
    let old_headers = headers(old_program);
    let new_headers = candidate.headers;
    let mut budget = Budget::new(Default::default(), cancel)
        .map_err(|error| ReloadValidationError::UpdateEvidence(error.to_string()))?;
    let previous_evidence = import_verified_evidence(
        &mut correspondence,
        old_program.update_evidence(),
        &old_headers,
        &mut budget,
    )
    .map_err(|error| ReloadValidationError::UpdateEvidence(error.to_string()))?;
    let history = correspondence
        .import(&retained.metadata, retained.headers.iter().cloned(), cancel)
        .map_err(identity_error)?;
    let evidence = import_verified_evidence(
        &mut correspondence,
        candidate.evidence,
        &new_headers,
        &mut budget,
    )
    .map_err(|error| ReloadValidationError::UpdateEvidence(error.to_string()))?;
    let coverage = correspondence
        .import(candidate.coverage, new_headers.iter().cloned(), cancel)
        .map_err(identity_error)?;
    let imported_headers = correspondence
        .import(&new_headers, new_headers.iter().cloned(), cancel)
        .map_err(identity_error)?;
    let result = (|| {
        compare_initializers(&previous_evidence, &evidence, &mut budget)?;
        let published = publication_demands(&evidence, &mut budget)?;
        let demands = union_demands(&history, &published, &mut budget)?;
        let facts = &coverage;
        let natives = facts.natives();
        let catalog = facts.proofs.catalog(cancel).map_err(UpdateError::from)?;
        check_coverage(
            &demands,
            &Coverage {
                evidence: &evidence,
                methods: &facts.methods,
                constructions: &facts.constructions,
                layouts: &facts.layouts,
                natives: &natives,
            },
            &catalog,
            &mut budget,
        )?;
        finish(demands, imported_headers, cancel)
    })();
    result.map_err(admission_error)
}

pub(crate) fn headers(program: &VerifiedProgram) -> Vec<NamedDeclaration> {
    contracts::inventory(program.modules().iter().map(Arc::as_ref))
        .filter(|record| matches!(record.contract, NamedContract::Implementation(_)))
        .collect()
}

fn finish(
    demands: DemandEnvelope,
    headers: Vec<NamedDeclaration>,
    cancel: &CancellationToken,
) -> Result<Arc<RetainedDemands>, UpdateError> {
    let mut seen = HashSet::new();
    let mut retained = Vec::new();
    for record in headers {
        cancel.check().map_err(|_| UpdateError::Cancelled)?;
        if seen.insert(record.declaration.clone()) {
            retained.push(record);
        }
    }
    Ok(Arc::new(RetainedDemands {
        metadata: demands,
        headers: retained,
    }))
}

fn identity_error(error: DefinitionReferenceError) -> ReloadValidationError {
    ReloadValidationError::UpdateEvidence(error.to_string())
}

fn admission_error(error: UpdateError) -> ReloadValidationError {
    let message = match error {
        UpdateError::InitializerChange { declaration } => format!(
            "static initializer {} changed",
            display(&ConcreteFunctionIdentity {
                generated: None,
                declaration,
                arguments: vec![],
            },),
        ),
        UpdateError::MissingTarget(target) => {
            format!("candidate is missing current target {}", display(&target))
        }
        UpdateError::MissingBody(body) => {
            format!("candidate is missing required body {}", display(&body))
        }
        UpdateError::MissingNative(application) => format!(
            "candidate is missing required native application {}",
            display(&application)
        ),
        UpdateError::UnresolvedSymbolicRoute(application) => format!(
            "candidate has no checked shared route for {}",
            display(&application)
        ),
        error => error.to_string(),
    };
    ReloadValidationError::UpdateEvidence(message)
}

fn display(identity: &ConcreteFunctionIdentity) -> String {
    let declaration = &identity.declaration;
    let path = declaration
        .segments()
        .iter()
        .map(|part| part.name)
        .collect::<Vec<_>>()
        .join("::");
    let name = format!("{}::{path}", declaration.module());
    if identity.arguments.is_empty() {
        name
    } else {
        format!("{name}<{:?}>", identity.arguments)
    }
}
