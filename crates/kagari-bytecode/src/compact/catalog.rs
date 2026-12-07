//! Independent admission of the compact module graph and its executable tables.

mod declarations;
mod exports;
pub(super) mod graph;
mod storage;

use self::{
    graph::{Graph, Work},
    storage::Storage,
};
use crate::compact::{program::CompactProgram, verify::VerifyError};
use kagari_base::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_exec::{exec_types::proofs::ProofCatalog, layout::LayoutValidationError};
use kagari_types::ty::substitution::TypeTransformError;

pub(super) fn verify_product(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let graph = Graph::new(program, cancel)?;
    let storage = Storage::new(program, &graph, cancel)?;
    declarations::unique_named(program, cancel)?;
    let proofs = declarations::proofs(program, cancel)?;
    let view_work = program.modules.len() + declarations::proof_work(program, cancel)?;
    let mut work = Work::new(cancel);
    let mut bodies = vec![Vec::new(); program.modules.len()];
    for (index, body) in program.functions.iter().enumerate() {
        check(cancel)?;
        bodies[graph.owner(body.identity.module())?].push((index, body));
    }
    let mut full = None;
    for (index, bodies) in bodies.iter().enumerate() {
        let scope = graph.scope(index);
        // A view scans program-wide records even when its visible subset is small.
        work.charge(view_work)?;
        let catalog = proofs
            .view(scope.iter().copied(), cancel)
            .map_err(type_error)?;
        require(
            catalog.overrides_valid(cancel).map_err(type_error)?,
            "trait overrides",
        )?;
        declarations::verify_module(&graph, index, bodies, &catalog, &storage, cancel)?;
        if index == program.root.index() {
            full = Some(catalog);
        }
    }
    let full = full.ok_or(VerifyError::InvalidProduct("root module"))?;
    exports::verify(&graph, &full, cancel)
}

/// Evidence uses the same owner inventory and scope rules as the product catalog.
pub(super) fn evidence_graph<'a>(
    program: &'a CompactProgram,
    cancel: &CancellationToken,
) -> Result<Graph<'a>, VerifyError> {
    Graph::new(program, cancel)
}

pub(super) fn evidence_proofs<'a>(
    graph: &Graph<'a>,
    cancel: &CancellationToken,
) -> Result<ProofCatalog<'a>, VerifyError> {
    let program = graph.program;
    declarations::proofs(program, cancel)?
        .view(graph.scope(program.root.index()).iter().copied(), cancel)
        .map_err(type_error)
}

pub(super) fn check(cancel: &CancellationToken) -> Result<(), VerifyError> {
    cancel.check().map_err(|_| VerifyError::Cancelled)
}

pub(super) fn require(valid: bool, what: &'static str) -> Result<(), VerifyError> {
    if valid {
        Ok(())
    } else {
        Err(VerifyError::InvalidProduct(what))
    }
}

pub(super) fn reference_error(error: DefinitionReferenceError) -> VerifyError {
    match error {
        DefinitionReferenceError::Cancelled => VerifyError::Cancelled,
        DefinitionReferenceError::LimitExceeded => VerifyError::Limit("definition references"),
        DefinitionReferenceError::InvalidContract => {
            VerifyError::InvalidProduct("definition references")
        }
    }
}

fn type_error(error: TypeTransformError) -> VerifyError {
    match error {
        TypeTransformError::Cancelled => VerifyError::Cancelled,
        TypeTransformError::LimitExceeded => VerifyError::Limit("linked type proofs"),
        TypeTransformError::InvalidContract => VerifyError::InvalidProduct("linked type proofs"),
    }
}

fn layout_error(error: LayoutValidationError) -> VerifyError {
    match error {
        LayoutValidationError::Cancelled => VerifyError::Cancelled,
        LayoutValidationError::Limit { resource, .. } => VerifyError::Limit(resource),
        LayoutValidationError::Invalid => VerifyError::InvalidProduct("declarations or layout"),
    }
}
