//! Independent admission of the compact module graph and its executable tables.

mod declarations;
mod exports;
pub(super) mod graph;
pub(super) mod interfaces;
pub(super) mod result;
mod storage;
pub(super) mod strings;

use self::{
    graph::{Graph, Work},
    storage::Storage,
};
use crate::compact::{program::CompactProgram, verify::VerifyError};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::{
        named::{NamedContract, NamedDeclaration},
        proofs::ProofCatalog,
    },
    layout::LayoutValidationError,
};
use kagari_types::{ty::substitution::TypeTransformError, visibility::Visibility};

pub(super) fn verify_product<'a>(
    program: &'a CompactProgram,
    cancel: &CancellationToken,
) -> Result<Graph<'a>, VerifyError> {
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
    exports::verify(&graph, &full, cancel)?;
    Ok(graph)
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

/// Named values for this slice come from unambiguous monomorphic local functions.
/// A local declaration gives authority only to code in its declaring body.
pub(super) fn local_callable_owner(record: &NamedDeclaration) -> Option<&DefinitionId> {
    let id = &record.declaration;
    let parent = id.parent()?;
    (id.depth() == 2
        && id.kind() == Some(DefinitionKind::Function)
        && id.occurrence() == Some(0)
        && parent.kind() == Some(DefinitionKind::Function)
        && record.visibility == Visibility::Private
        && record.ambiguous_local_body.is_none()
        && matches!(&record.contract, NamedContract::Function(decl)
            if decl.implementation == CallableImplementation::Script && decl.signature.generic_params.is_empty()))
        .then_some(parent)
}

pub(super) fn direct_script(record: &NamedDeclaration) -> bool {
    let id = &record.declaration;
    id.occurrence() == Some(0)
        && match id.kind() {
            Some(DefinitionKind::Function) => id.depth() == 1,
            Some(DefinitionKind::Method) => {
                id.depth() == 2
                    && id
                        .parent()
                        .is_some_and(|parent| parent.kind() == Some(DefinitionKind::Impl))
            }
            _ => false,
        }
        && matches!(&record.contract, NamedContract::Function(decl)
            if decl.implementation == CallableImplementation::Script)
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
